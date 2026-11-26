#!/usr/bin/env node
// Compares a C/C++ expected-answer file (fixtures/cpp-mini/expected.json, watch/cpp/<repo>.json;
// format in watch/cpp/README.md) with repo-atlas data. The data's function ids are not used as keys:
// every data function is mapped to an expected key by its file and line, so the script works with
// whatever id format the extractor picks.
//
//   node scripts/cpp-compare.mjs <expected.json> <atlas-data.json> [--report <report.json>]
//        [--stage C1|C2|C3|all|C1,C2] [--json <out.json>] [--quiet]
//
// Exit: 0 when every item of the chosen stages (default C1) is found with the same kind,
// 1 when something is missing or differs, 2 on bad input.
import { readFileSync, writeFileSync } from 'node:fs';

const argv = process.argv.slice(2);
const opt = { stage: 'C1' };
const pos = [];
for (let i = 0; i < argv.length; i++) {
  const a = argv[i];
  if (a === '--report' || a === '--stage' || a === '--json') opt[a.slice(2)] = argv[++i];
  else if (a === '--quiet') opt.quiet = true;
  else if (a === '-h' || a === '--help') usage(0);
  else if (a.startsWith('--')) usage(2, '모르는 옵션: ' + a);
  else pos.push(a);
}
if (pos.length !== 2) usage(2);
function usage(code, msg) {
  if (msg) console.error(msg);
  console.error('쓰는 법: node scripts/cpp-compare.mjs <정답.json> <atlas-data.json> [--report <보고서.json>] [--stage C1|C2|C3|all|C1,C2] [--json <결과.json>] [--quiet]');
  process.exit(code);
}
const read = (p) => {
  try {
    return JSON.parse(readFileSync(p, 'utf8'));
  } catch (e) {
    console.error('읽지 못함: ' + p + ': ' + e.message);
    process.exit(2);
  }
};
const exp = read(pos[0]);
const data = read(pos[1]);
const report = opt.report ? read(opt.report) : null;
if (exp.schema !== 'repo-atlas-cpp-expected/1') usage(2, '정답 파일의 schema가 repo-atlas-cpp-expected/1이 아님');
if (data.schema !== 'repo-atlas/1' || !data.base) usage(2, '데이터 파일이 repo-atlas/1이 아님');
const stages = opt.stage === 'all' ? ['C1', 'C2', 'C3'] : opt.stage.split(',');
const inStage = (x) => stages.includes(x.stage || 'C1');

// ---- functions: data id -> expected key, by (file, line)
const norm = (f) => String(f || '').replace(/\\/g, '/').replace(/^(\.\/)+/, '');
const sameFile = (dataFile, expFile) => dataFile === expFile || dataFile.endsWith('/' + expFile);
const crateName = new Map((data.crates || []).map((c) => [c.id, c.name]));
const expFns = exp.functions || [];
const byLine = new Map(); // line -> expected functions that may sit there
for (const f of expFns) {
  for (let l = f.start ?? f.line; l <= f.line; l++) {
    if (!byLine.has(l)) byLine.set(l, []);
    byLine.get(l).push(f);
  }
}
const lastName = (key) => key.replace(/\(.*$/, '').split('::').pop().replace(/<.*>$/, '');
const idToKey = new Map();
const keyToIds = new Map();
const ambiguous = [];
const unmapped = [];
for (const fn of data.base.functions) {
  const file = norm(fn.file);
  let cand = (byLine.get(fn.line) || []).filter((f) => sameFile(file, f.file));
  if (cand.length > 1) {
    const named = cand.filter((f) => String(fn.name || fn.id).includes(lastName(f.key)));
    if (named.length >= 1) cand = named;
    if (cand.length > 1) {
      const exact = cand.filter((f) => f.line === fn.line);
      if (exact.length) cand = exact;
    }
  }
  if (cand.length === 1) {
    idToKey.set(fn.id, cand[0].key);
    if (!keyToIds.has(cand[0].key)) keyToIds.set(cand[0].key, []);
    keyToIds.get(cand[0].key).push(fn.id);
  } else if (cand.length > 1) ambiguous.push(fn.id + ' (' + fn.file + ':' + fn.line + ')');
  else unmapped.push(fn);
}
const dataFn = new Map(data.base.functions.map((f) => [f.id, f]));

const res = { expected: pos[0], data: pos[1], stages, complete: !!exp.complete };
// functions
{
  const r = { expected: 0, found: 0, missing: [], duplicated: [], targetDiff: [], extra: [], forbidden: [], ambiguous };
  for (const f of expFns) {
    if (!inStage(f)) continue;
    r.expected++;
    const ids = keyToIds.get(f.key) || [];
    if (!ids.length) r.missing.push(f.key + '  ' + f.file + ':' + f.line);
    else {
      r.found++;
      if (ids.length > 1) r.duplicated.push(f.key + ': ' + ids.join(', '));
      const crate = crateName.get(dataFn.get(ids[0]).crate) ?? dataFn.get(ids[0]).crate;
      if (f.target && !f.header && crate !== f.target) r.targetDiff.push(f.key + ': 정답 ' + f.target + ', 지금 ' + crate);
    }
  }
  if (exp.complete) {
    const forbidden = (exp.notFunctions || []).flatMap((n) => String(n.at).split(', ').map((a) => ({ a, what: n.what })));
    for (const fn of unmapped) {
      const at = norm(fn.file) + ':' + fn.line;
      const hit = forbidden.find((n) => sameFile(norm(fn.file), n.a.replace(/:\d+$/, '')) && Number(n.a.split(':').pop()) === fn.line);
      if (hit) r.forbidden.push(fn.id + '  ' + at + ' (' + hit.what + ')');
      else r.extra.push(fn.id + '  ' + at);
    }
  }
  res.functions = r;
}
// edges
{
  const pairs = new Map(); // "from\tto" -> Set(kind)
  let toUnmapped = 0;
  for (const e of data.base.edges) {
    const a = idToKey.get(e.from);
    const b = idToKey.get(e.to);
    if (a === undefined || b === undefined) {
      toUnmapped++;
      continue;
    }
    const k = a + '\t' + b;
    if (!pairs.has(k)) pairs.set(k, new Set());
    pairs.get(k).add(e.kind);
  }
  const r = { expected: 0, found: 0, kindDiff: [], missing: [], extra: [], forbidden: [], toUnmappedFunctions: toUnmapped, byKind: {} };
  const sites = new Map();
  for (const e of exp.edges || []) {
    if (!inStage(e)) continue;
    r.expected++;
    const bk = (r.byKind[e.kind] ??= { expected: 0, found: 0 });
    bk.expected++;
    const got = pairs.get(e.from + '\t' + e.to);
    const label = e.from + ' -> ' + e.to + ' [' + e.kind + '] ' + (Array.isArray(e.at) ? e.at[0] : e.at);
    let ok = false;
    if (!got) r.missing.push(label + (keyToIds.has(e.from) && keyToIds.has(e.to) ? '' : ' (함수 없음)'));
    else if (!got.has(e.kind)) r.kindDiff.push(label + ': 지금 ' + [...got].join(','));
    else {
      r.found++;
      bk.found++;
      ok = true;
    }
    if (e.site !== undefined) {
      const s = sites.get(e.site) ?? { all: 0, ok: 0, any: 0 };
      s.all++;
      if (ok) s.ok++;
      if (got) s.any++;
      sites.set(e.site, s);
    }
  }
  if (sites.size) {
    const v = [...sites.values()];
    r.sites = { expected: v.length, found: v.filter((s) => s.ok === s.all).length, partial: v.filter((s) => s.any > 0 && s.ok < s.all).length, none: v.filter((s) => s.any === 0).length };
  }
  if (exp.complete) {
    const known = new Set((exp.edges || []).map((e) => e.from + '\t' + e.to));
    const bad = (exp.notEdges || []).filter((n) => n.to);
    for (const [k, kinds] of pairs) {
      const [a, b] = k.split('\t');
      const hit = bad.find((n) => n.from === a && n.to === b && kinds.has(n.kind));
      if (hit) r.forbidden.push(a + ' -> ' + b + ' [' + hit.kind + '] (' + hit.why + ')');
      if (!known.has(k)) r.extra.push(a + ' -> ' + b + ' [' + [...kinds].join(',') + ']');
    }
  }
  res.edges = r;
}
// commands
{
  const cmds = data.base.commands || [];
  const rootKey = (c) => idToKey.get(c.root);
  const r = { expected: 0, found: 0, missing: [], inlineFound: 0, inlineMissing: [], inlineUnchecked: 0, extra: [] };
  const used = new Set();
  const inline = report?.adapters?.inlineHandlers;
  for (const e of exp.commands || []) {
    if (!inStage(e)) continue;
    r.expected++;
    if (e.inline !== undefined) {
      if (!inline) r.inlineUnchecked++;
      else if (inline.includes(e.inline)) r.inlineFound++;
      else r.inlineMissing.push(e.path + ' (' + e.inline + ')');
      continue;
    }
    const hit = cmds.filter((c) => rootKey(c) === e.root && !used.has(c.id));
    const pick = hit.find((c) => e.path && String(c.label ?? c.id).includes(e.path.split(' ').pop())) ?? hit[0];
    if (pick) {
      r.found++;
      used.add(pick.id);
    } else r.missing.push(e.path + ' -> ' + e.root);
  }
  const roots = new Set((exp.commands || []).map((e) => e.root));
  for (const c of cmds) if (!roots.has(rootKey(c))) r.extra.push(c.id + ' -> ' + (rootKey(c) ?? c.root + ' (정답에 없는 함수)'));
  res.commands = r;
}
// tests, public API (FFI) and signal handlers (C2-2, docs/result-cpp2/C2-2-design.md). Every check
// that fails goes into the `missing` list of tests, api or commands with the reason in front.
function compareTestsApi() {
  const out = {};
  const c2 = stages.includes('C2');
  const keyOf = (id) => idToKey.get(id) ?? id + ' (정답 key 없음)';
  const sameAt = (dataAt, expAt) => {
    const [df, dl] = [norm(String(dataAt).replace(/:\d+$/, '')), String(dataAt).split(':').pop()];
    return sameFile(df, expAt.replace(/:\d+$/, '')) && dl === expAt.split(':').pop();
  };
  const tests = (exp.tests || []).filter(inStage);
  if (tests.length) {
    const r = { expected: 0, found: 0, missing: [], extra: [], testCode: 0 };
    const dts = data.tests || [];
    const used = new Set();
    for (const t of tests) {
      r.expected++;
      const tgt = (d) => crateName.get(d.crate) ?? d.crate;
      const byName = dts.filter((d) => d.name === t.name);
      const d = byName.find((x) => !t.target || tgt(x) === t.target) ?? byName[0];
      if (!d) {
        r.missing.push('없음: ' + t.name + (t.entry ? ' -> ' + t.entry.join(', ') : ''));
        continue;
      }
      used.add(d);
      const why = [];
      if (t.target && tgt(d) !== t.target) why.push('타깃 ' + tgt(d) + ', 정답 ' + t.target);
      if (t.framework && d.framework !== t.framework) why.push('framework ' + d.framework + ', 정답 ' + t.framework);
      if (t.entry) {
        const got = new Set((d.entry || []).map(keyOf));
        const lack = t.entry.filter((k) => !got.has(k));
        const more = [...got].filter((k) => !t.entry.includes(k));
        if (lack.length || more.length) why.push('entry 놓침 [' + lack.join('; ') + '], 더 [' + more.join('; ') + ']');
      }
      if (why.length) r.missing.push('다름: ' + t.name + ': ' + why.join(' / '));
      else r.found++;
    }
    if (exp.complete) for (const d of dts) if (!used.has(d)) r.extra.push(d.name);
    if (c2) {
      for (const n of exp.notTests || []) {
        for (const d of dts) {
          if (d.name === n.name || (n.contains && d.name.includes(n.contains))) r.missing.push('있으면 안 됨: ' + d.name + ' (' + n.why + ')');
        }
      }
    }
    r.testCode = (exp.testCode || []).length;
    out.tests = r;
  }
  // test code (Rust's Role::Test and Role::TestOnly) is not in the graph at any stage: an answer
  // that lists it as functions (cpp-mini, cpp-http) does not expect it, its edges or its main's
  // command, and a data function at its place is one that must not be there
  const gone = new Set((exp.testCode || []).map((t) => t.key));
  for (const t of exp.testCode || []) {
    const fn = data.base.functions.find((f) => sameFile(norm(f.file), t.file) && f.line === t.line);
    if (fn) res.functions.forbidden.push(t.key + ' ' + t.file + ':' + t.line + ' (시험 ' + t.role + ' 코드는 그래프에 넣지 않음)');
  }
  const drop = (sec, keep) => {
    const before = sec.missing.length;
    sec.missing = sec.missing.filter(keep);
    sec.expected -= before - sec.missing.length;
  };
  drop(res.functions, (x) => !gone.has(x.split('  ')[0]));
  drop(res.commands, (x) => !gone.has(x.split(' -> ').pop()));
  drop(res.edges, (x) => {
    const [from, rest] = x.split(' -> ');
    const to = rest.replace(/ \[[^\]]*\] .*$/, '');
    if (!gone.has(from) && !gone.has(to)) return true;
    const kind = rest.match(/ \[([^\]]*)\] /)?.[1];
    if (res.edges.byKind[kind]) res.edges.byKind[kind].expected--;
    return false;
  });
  const apis = (exp.api || []).filter(inStage);
  const ffi = (data.base.commands || []).filter((c) => c.group === 'FFI');
  if (apis.length) {
    const r = { expected: 0, found: 0, missing: [], extra: [] };
    for (const a of apis) {
      r.expected++;
      const c = ffi.find((x) => idToKey.get(x.root) === a.key);
      if (!c) {
        r.missing.push('없음: ' + a.key);
        continue;
      }
      const why = [];
      if (a.verb && c.verb !== a.verb) why.push('verb ' + c.verb + ', 정답 ' + a.verb);
      if (a.label && c.label !== a.label) why.push('label ' + c.label + ', 정답 ' + a.label);
      if (a.reg && !(c.reg && sameAt(c.reg, a.reg))) why.push('reg ' + c.reg + ', 정답 ' + a.reg);
      if (why.length) r.missing.push('다름: ' + a.key + ': ' + why.join(' / '));
      else r.found++;
    }
    const keys = new Set(apis.map((a) => a.key));
    if (exp.complete) for (const c of ffi) if (!keys.has(idToKey.get(c.root))) r.extra.push(c.id + ' -> ' + keyOf(c.root));
    if (c2) for (const n of exp.notApi || []) for (const c of ffi) if (n.key && idToKey.get(c.root) === n.key) r.missing.push('있으면 안 됨: ' + c.id + ' (' + n.why + ')');
    // FFI commands are answered here, not in commands
    if (res.commands) res.commands.extra = res.commands.extra.filter((x) => !ffi.some((c) => x.startsWith(c.id + ' -> ') && keys.has(idToKey.get(c.root))));
    out.api = r;
  }
  const sigs = (exp.commands || []).filter((e) => e.verb === 'SIGNAL' && inStage(e));
  if (sigs.length && res.commands) {
    const r = { expected: 0, found: 0 };
    for (const e of sigs) {
      r.expected++;
      const c = (data.base.commands || []).find((x) => x.verb === 'SIGNAL' && idToKey.get(x.root) === e.root);
      if (!c) continue; // counted as missing by the commands section
      const why = [];
      if (c.group !== e.group) why.push('group ' + c.group + ', 정답 ' + e.group);
      for (const s of e.signals || []) if (!String(c.label).includes(s)) why.push('label에 ' + s + ' 없음');
      if (e.reg && !(c.reg && sameAt(c.reg, e.reg))) why.push('reg ' + c.reg + ', 정답 ' + e.reg);
      if (why.length) res.commands.missing.push('SIGNAL 다름: ' + e.root + ': ' + why.join(' / '));
      else r.found++;
    }
    if (c2) {
      for (const n of exp.notSignals || []) {
        for (const c of data.base.commands || []) {
          if (c.verb === 'SIGNAL' && ((n.key && idToKey.get(c.root) === n.key) || (c.reg && sameAt(c.reg, n.at)))) res.commands.missing.push('있으면 안 되는 SIGNAL: ' + c.id + ' (' + n.why + ')');
        }
      }
    }
    out.signals = r;
  }
  return out;
}
Object.assign(res, compareTestsApi());
res.unmappedFunctions = unmapped.length;
cliCheck(exp, data, idToKey, inStage, res);

// C2-3 CLI: for every expected CLI command whose root was found, a data command with that root and
// exactly the expected path as its label, the same group and verb, reg (file suffix) and desc when
// given; no data command matching a notCommands entry (by root key or by path). Problems are added
// to res.commands.missing so that they count and show with the commands; details go to res.cli.
function cliCheck(exp, data, idToKey, inStage, res) {
  const cmds = data.base.commands || [];
  const label = (c) => c.label ?? c.id;
  const sameAt = (got, want) => {
    const g = String(got ?? '').replace(/\\/g, '/').replace(/^(\.\/)+/, '');
    return g === want || g.endsWith('/' + want);
  };
  const r = { expected: 0, pathFound: 0, pathDiff: [], groupDiff: [], regDiff: [], descDiff: [], forbidden: [] };
  // HTTP API and gRPC commands share roots and paths across verbs; compareRoutes checks them
  const route = (c) => c.group === 'HTTP API' || c.group === 'gRPC';
  for (const e of (exp.commands || []).filter((c) => c.group && !route(c) && c.root && inStage(c))) {
    const same = cmds.filter((c) => idToKey.get(c.root) === e.root);
    if (!same.length) continue; // missing: counted by the commands block
    r.expected++;
    const hit = same.find((c) => label(c) === e.path);
    if (!hit) {
      r.pathDiff.push(e.path + ' -> ' + e.root + ': 지금 ' + same.map(label).join(', '));
      continue;
    }
    r.pathFound++;
    if (hit.group !== e.group || hit.verb !== e.verb) r.groupDiff.push(e.path + ': 정답 ' + e.group + '/' + e.verb + ', 지금 ' + hit.group + '/' + hit.verb);
    if (e.reg && !sameAt(hit.reg, e.reg)) r.regDiff.push(e.path + ': 정답 ' + e.reg + ', 지금 ' + hit.reg);
    if (e.desc && hit.desc !== e.desc) r.descDiff.push(e.path + ': 정답 ' + JSON.stringify(e.desc) + ', 지금 ' + JSON.stringify(hit.desc));
  }
  // FFI commands (C2-2) say a function is a public API, not that a branch is a command
  for (const n of (exp.notCommands || []).filter(inStage)) {
    for (const c of cmds.filter((c) => c.group !== 'FFI')) {
      if ((n.root && idToKey.get(c.root) === n.root) || (n.path && label(c) === n.path)) r.forbidden.push(label(c) + ' -> ' + (idToKey.get(c.root) ?? c.root) + ' (' + n.at + ': ' + n.why + ')');
    }
  }
  res.cli = r;
  const tag = (t, xs) => xs.map((x) => t + ': ' + x);
  res.commands.missing.push(...tag('CLI 경로 다름', r.pathDiff), ...tag('CLI 묶음 다름', r.groupDiff), ...tag('CLI 등록 위치 다름', r.regDiff), ...tag('CLI 설명 다름', r.descDiff), ...tag('있으면 안 되는 커맨드', r.forbidden));
}

const bad =
  res.functions.missing.length + res.functions.forbidden.length + res.edges.missing.length + res.edges.kindDiff.length + res.edges.forbidden.length +
  res.commands.missing.length + res.commands.inlineMissing.length + (res.tests?.missing.length ?? 0) + (res.api?.missing.length ?? 0);
res.ok = bad === 0;
res.routes = compareRoutes(exp, data, idToKey, inStage, res);
if (opt.json) writeFileSync(opt.json, JSON.stringify(res, null, 1) + '\n');

const out = [];
const row = (name, r, extra = '') => out.push('| ' + name + ' | ' + r.expected + ' | ' + r.found + ' | ' + extra + ' |');
out.push('# ' + (exp.target || pos[0]) + ' 대조 (' + stages.join(', ') + ')', '');
out.push('| 항목 | 정답 | 찾음 | 그 밖 |', '|---|---|---|---|');
const f = res.functions;
row('함수', f, '놓침 ' + f.missing.length + (exp.complete ? ', 더 찾음 ' + f.extra.length + ', 있으면 안 됨 ' + f.forbidden.length : '') + ', 두 번 ' + f.duplicated.length + ', 타깃 다름 ' + f.targetDiff.length);
const e = res.edges;
row('엣지', e, '놓침 ' + e.missing.length + ', 종류 다름 ' + e.kindDiff.length + (exp.complete ? ', 더 찾음 ' + e.extra.length + ', 있으면 안 됨 ' + e.forbidden.length : ''));
for (const [k, v] of Object.entries(e.byKind)) row('엣지 ' + k, v);
if (e.sites) out.push('| 호출 표본(곳) | ' + e.sites.expected + ' | ' + e.sites.found + ' | 일부만 ' + e.sites.partial + ', 없음 ' + e.sites.none + ' |');
const c = res.commands;
row('커맨드', c, '놓침 ' + c.missing.length + ', 정답에 없는 커맨드 ' + c.extra.length + (c.inlineFound + c.inlineMissing.length + c.inlineUnchecked ? ', 인라인 ' + c.inlineFound + '/' + (c.inlineFound + c.inlineMissing.length + c.inlineUnchecked) : ''));
if (res.tests) row('시험', res.tests, '맞지 않음 ' + res.tests.missing.length + (exp.complete ? ', 정답에 없는 시험 ' + res.tests.extra.length : '') + ', 시험 전용 코드 ' + res.tests.testCode);
if (res.api) row('FFI API', res.api, '맞지 않음 ' + res.api.missing.length + (exp.complete ? ', 정답에 없는 FFI ' + res.api.extra.length : ''));
if (res.signals) row('신호 처리기', res.signals, '');
out.push('', '데이터 함수 ' + data.base.functions.length + '개 중 정답 key에 맞춘 것 ' + idToKey.size + '개, 못 맞춘 것 ' + unmapped.length + '개' + (ambiguous.length ? ', 겹친 것 ' + ambiguous.length + '개' : ''));
const list = (title, xs) => {
  if (!xs.length) return;
  out.push('', title + ' (' + xs.length + ')');
  for (const x of xs.slice(0, 40)) out.push('- ' + x);
  if (xs.length > 40) out.push('- 그 밖 ' + (xs.length - 40) + '개');
};
if (!opt.quiet) {
  list('놓친 함수', f.missing);
  list('있으면 안 되는 함수', f.forbidden);
  list('정답에 없는 함수', f.extra);
  list('두 번 나온 함수', f.duplicated);
  list('타깃이 다른 함수', f.targetDiff);
  list('겹쳐 맞추지 못한 데이터 함수', f.ambiguous);
  list('놓친 엣지', e.missing);
  list('종류가 다른 엣지', e.kindDiff);
  list('있으면 안 되는 엣지', e.forbidden);
  list('정답에 없는 엣지', e.extra);
  list('놓친 커맨드', c.missing);
  list('놓친 인라인 진입점', c.inlineMissing);
  list('정답에 없는 커맨드', c.extra);
  if (res.tests) list('맞지 않는 시험', res.tests.missing);
  if (res.tests && exp.complete) list('정답에 없는 시험', res.tests.extra);
  if (res.api) list('맞지 않는 FFI API', res.api.missing);
  if (res.api && exp.complete) list('정답에 없는 FFI', res.api.extra);
}
// C2-1 indirect edges: `via` and `conf` of the expected edges that have them, and indirect call sites
// (`isite`) found whole, in part or not at all. A different via or conf fails the run.
function compareIndirect(exp, data, idToKey, inStage, res, out, opt) {
  // edges to or from test code (`testCode`) are not in the graph, as in the edges block
  const testCode = new Set((exp.testCode || []).map((t) => t.key));
  const want = (exp.edges || []).filter((e) => inStage(e) && !testCode.has(e.from) && !testCode.has(e.to) && (e.isite !== undefined || e.via !== undefined || e.conf !== undefined));
  if (!want.length) return;
  const got = new Map(); // "from\tto\tkind" -> data edge
  for (const d of data.base.edges) {
    const k = idToKey.get(d.from) + '\t' + idToKey.get(d.to) + '\t' + d.kind;
    if (!got.has(k)) got.set(k, d);
  }
  const r = { expected: want.length, found: 0, viaDiff: [], confDiff: [], sites: { expected: 0, found: 0, partial: 0, none: 0 } };
  const sites = new Map();
  for (const e of want) {
    const d = got.get(e.from + '\t' + e.to + '\t' + e.kind);
    const label = e.from + ' -> ' + e.to + ' [' + e.kind + ']';
    if (d) {
      r.found++;
      if (e.via !== undefined && (d.via ?? '') !== e.via) r.viaDiff.push(label + ': 정답 ' + e.via + ', 지금 ' + (d.via ?? '(없음)'));
      if ((e.conf ?? '') !== (d.conf ?? '')) r.confDiff.push(label + ': 정답 ' + (e.conf ?? '(없음)') + ', 지금 ' + (d.conf ?? '(없음)'));
    }
    if (e.isite !== undefined) {
      const s = sites.get(e.isite) ?? { all: 0, ok: 0 };
      s.all++;
      if (d) s.ok++;
      sites.set(e.isite, s);
    }
  }
  for (const s of sites.values()) {
    r.sites.expected++;
    if (s.ok === s.all) r.sites.found++;
    else if (s.ok > 0) r.sites.partial++;
    else r.sites.none++;
  }
  res.indirect = r;
  if (r.viaDiff.length + r.confDiff.length) res.ok = false;
  if (opt.json) writeFileSync(opt.json, JSON.stringify(res, null, 1) + '\n');
  out.push('', '## 간접 엣지 (C2-1)', '', '| 항목 | 정답 | 찾음 | 그 밖 |', '|---|---|---|---|');
  out.push('| via, conf가 있는 엣지 | ' + r.expected + ' | ' + r.found + ' | via 다름 ' + r.viaDiff.length + ', conf 다름 ' + r.confDiff.length + ' |');
  out.push('| 간접 호출 곳 | ' + r.sites.expected + ' | ' + r.sites.found + ' | 일부만 ' + r.sites.partial + ', 없음 ' + r.sites.none + ' |');
  if (!opt.quiet) {
    for (const [title, xs] of [['via가 다른 엣지', r.viaDiff], ['conf가 다른 엣지', r.confDiff]]) {
      if (!xs.length) continue;
      out.push('', title + ' (' + xs.length + ')');
      for (const x of xs.slice(0, 40)) out.push('- ' + x);
    }
  }
}
compareIndirect(exp, data, idToKey, inStage, res, out, opt);
compareCollisions(exp, report, res, out);
compareProgramNames(exp, data, idToKey, inStage, res, out, opt, report);

console.log(out.join('\n'));
process.exit(res.ok ? 0 : 1);

// C2-4: HTTP API and gRPC commands must also have the answer's verb, label (path or Service.Method)
// and registration line. Data routes that match no answer are listed, and fail when the answer
// lists every route (complete or routesComplete). Prints its own table before the main one.
function compareRoutes(exp, data, idToKey, inStage, res) {
  const isRoute = (c) => c.group === 'HTTP API' || c.group === 'gRPC';
  const want = (exp.commands || []).filter((e) => inStage(e) && isRoute(e) && e.inline === undefined);
  if (!want.length) return undefined;
  const sig = (verb, label, root) => verb + ' ' + label + ' -> ' + root;
  const have = new Map();
  for (const c of (data.base.commands || []).filter(isRoute)) have.set(sig(c.verb, c.label, idToKey.get(c.root) ?? c.root), c);
  const r = { expected: want.length, found: 0, missing: [], regDiff: [], extra: [] };
  const wanted = new Set();
  for (const e of want) {
    const k = sig(e.verb, e.path, e.root);
    wanted.add(k);
    const c = have.get(k);
    if (!c) r.missing.push(k);
    else {
      r.found++;
      if (e.reg && !norm(c.reg).endsWith(e.reg)) r.regDiff.push(k + ': 정답 ' + e.reg + ', 지금 ' + c.reg);
    }
  }
  for (const k of have.keys()) if (!wanted.has(k)) r.extra.push(k);
  const strict = exp.complete || exp.routesComplete;
  if (r.missing.length || r.regDiff.length || (strict && r.extra.length)) res.ok = false;
  const lines = ['| HTTP와 gRPC 라우트(동사, 경로, 루트) | ' + r.expected + ' | ' + r.found + ' | 놓침 ' + r.missing.length + ', 등록 줄 다름 ' + r.regDiff.length + ', 정답에 없는 라우트 ' + r.extra.length + ' |'];
  if (!opt.quiet) {
    for (const [t, xs] of [['놓친 라우트', r.missing], ['등록 줄이 다른 라우트', r.regDiff], ['정답에 없는 라우트', r.extra]]) {
      if (xs.length) lines.push('', t + ' (' + xs.length + ')', ...xs.map((x) => '- ' + x));
    }
  }
  console.log(['| 항목 | 정답 | 찾음 | 그 밖 |', '|---|---|---|---|', ...lines, ''].join('\n'));
  return r;
}

// C3-2: the executable commands' labels (the answer's `path` of a C1 command) and the first word of
// every CLI path of two words or more, which must be the label of an executable command. A label that differs fails
// only when the report says the targets are CMake's (`targetsFrom` cmake or cmake-configure): top
// folder targets cannot know a program's name. A CLI path that starts otherwise always fails.
function compareProgramNames(exp, data, idToKey, inStage, res, out, opt, report) {
  const want = (exp.commands || []).filter((e) => inStage(e) && !e.group && e.path && e.root && e.inline === undefined);
  const cmds = data.base.commands || [];
  const bins = cmds.filter((c) => c.verb === 'BIN');
  if (!want.length && !bins.length) return;
  const cmake = /^cmake/.test(report?.targetsFrom ?? '');
  const r = { expected: want.length, found: 0, labelDiff: [], cli: 0, cliFound: 0, prefixDiff: [] };
  for (const e of want) {
    const b = bins.find((c) => idToKey.get(c.root) === e.root);
    if (!b) continue;
    if (b.label === e.path) r.found++;
    else r.labelDiff.push(e.root + ': 정답 ' + e.path + ', 지금 ' + b.label);
  }
  const labels = new Set(bins.map((c) => c.label));
  // a one-word path is a name the program runs as (argv[0], `mcount`), not checked
  for (const c of cmds.filter((c) => c.group === 'CLI' && String(c.label).includes(' '))) {
    r.cli++;
    const first = String(c.label).split(' ')[0];
    if (labels.has(first)) r.cliFound++;
    else r.prefixDiff.push(c.label + ': 실행 파일 커맨드 ' + [...labels].join(', '));
  }
  res.programNames = r;
  if ((cmake && r.labelDiff.length) || r.prefixDiff.length) res.ok = false;
  if (opt.json) writeFileSync(opt.json, JSON.stringify(res, null, 1) + '\n');
  out.push('', '## 실행 파일 이름 (C3-2)', '', '| 항목 | 정답 | 찾음 | 그 밖 |', '|---|---|---|---|');
  out.push('| 실행 파일 커맨드 이름 | ' + r.expected + ' | ' + r.found + ' | 다름 ' + r.labelDiff.length + (cmake ? '' : ' (타깃이 CMake 것이 아니라 실패로 세지 않음)') + ' |');
  out.push('| CLI 경로의 첫 낱말이 실행 파일 이름 | ' + r.cli + ' | ' + r.cliFound + ' | 다름 ' + r.prefixDiff.length + ' |');
  if (!opt.quiet) {
    for (const [title, xs] of [['이름이 다른 실행 파일 커맨드', r.labelDiff], ['첫 낱말이 실행 파일 이름이 아닌 CLI 경로', r.prefixDiff]]) {
      if (!xs.length) continue;
      out.push('', title + ' (' + xs.length + ')');
      for (const x of xs.slice(0, 40)) out.push('- ' + x);
    }
  }
}

// C3-5: the answer's `commandCollisions` (one route registered in several places with the same
// verb, path and root, which compareRoutes sees once) must be the report's adapters.commandCollisions
function compareCollisions(exp, report, res, out) {
  if (!exp.commandCollisions || !report) return;
  const want = [...exp.commandCollisions].sort();
  const got = [...(report.adapters?.commandCollisions ?? [])].sort();
  const missing = want.filter((x) => !got.includes(x));
  const extra = got.filter((x) => !want.includes(x));
  if (missing.length || extra.length) res.ok = false;
  out.push('', '| 커맨드 충돌(같은 동사와 경로의 등록 곳) | ' + want.length + ' | ' + (want.length - missing.length) + ' | 놓침 ' + missing.length + ', 정답에 없음 ' + extra.length + ' |');
  for (const x of [...missing.map((m) => '놓침: ' + m), ...extra.map((m) => '정답에 없음: ' + m)]) out.push('- ' + x);
}
