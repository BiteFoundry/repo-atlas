#!/usr/bin/env node
// Seeded sample of call sites from a cxxscan output (watch/cpp/README.md).
//
//   node watch/cpp/tools/sample.mjs <scan.json> [--exclude a/,b/] [--seed 20261111] [--n 30] [--check watch/cpp/<repo>.json]
//
// Without --check it prints the sampled sites. With --check it also compares them with the edges of
// the expected file (site number, caller, call position, callees) and exits 1 on any difference.
import { readFileSync } from 'node:fs';

const argv = process.argv.slice(2);
const opt = { seed: 20261111, n: 30, exclude: '' };
const pos = [];
for (let i = 0; i < argv.length; i++) {
  if (['--exclude', '--seed', '--n', '--check'].includes(argv[i])) opt[argv[i].slice(2)] = argv[++i];
  else pos.push(argv[i]);
}
if (pos.length !== 1) {
  console.error('쓰는 법: node watch/cpp/tools/sample.mjs <scan.json> [--exclude a/,b/] [--seed N] [--n N] [--check <정답.json>]');
  process.exit(2);
}
const scan = JSON.parse(readFileSync(pos[0], 'utf8'));
const excl = String(opt.exclude).split(',').filter(Boolean);
const ex = (f) => f.startsWith('build/') || excl.some((p) => f.startsWith(p));

// every definition by USR, and for a dynamic call the method plus every override seen in the scan
const defs = new Map(scan.defs.map((d) => [d.usr, d]));
const children = new Map();
for (const [u, bases] of Object.entries(scan.overrides)) for (const b of bases) (children.get(b) ?? children.set(b, []).get(b)).push(u);
const overriders = (u) => {
  const out = new Set();
  const st = [u];
  while (st.length) for (const c of children.get(st.pop()) ?? []) if (!out.has(c)) out.add(c), st.push(c);
  return [...out];
};
const targets = (c) => (c.dynamic ? [c.callee, ...overriders(c.callee)] : [c.callee]).filter((u) => defs.has(u));

// the frame: functions with a body, and their call sites to repository functions
const funcs = scan.defs.filter((d) => !d.defaulted && !ex(d.file)).sort((a, b) => (a.file < b.file ? -1 : a.file > b.file ? 1 : a.line - b.line));
const sites = new Map();
for (const c of scan.calls) {
  if (ex(c.file)) continue;
  const tg = targets(c).map((u) => defs.get(u));
  if (!tg.length || tg.some((t) => t.kind === 'Constructor' || t.kind === 'Destructor' || t.defaulted || ex(t.file))) continue;
  (sites.get(c.caller) ?? sites.set(c.caller, []).get(c.caller)).push({ ...c, targets: tg });
}

// mulberry32
let a = Number(opt.seed) | 0;
const rnd = () => {
  a = (a + 0x6d2b79f5) | 0;
  let t = Math.imul(a ^ (a >>> 15), 1 | a);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
};
const order = funcs.slice();
for (let i = order.length - 1; i > 0; i--) {
  const j = Math.floor(rnd() * (i + 1));
  [order[i], order[j]] = [order[j], order[i]];
}
const picked = [];
let looked = 0;
for (const f of order) {
  if (picked.length === Number(opt.n)) break;
  looked++;
  const s = sites.get(f.usr);
  if (s && s.length) picked.push({ caller: f, call: s[Math.floor(rnd() * s.length)] });
}
const withSites = funcs.filter((f) => sites.has(f.usr)).length;
const total = [...sites.values()].reduce((n, s) => n + s.length, 0);
console.log('함수 ' + funcs.length + '개, 부르는 곳이 있는 함수 ' + withSites + '개, 부르는 곳 ' + total + '개, 본 함수 ' + looked + '개');
picked.forEach(({ caller, call }, i) => {
  const flags = (call.dynamic ? ' 가상' : '') + (call.macroBody ? ' 매크로 본문' : call.macro ? ' 매크로 인자' : '');
  console.log('#' + (i + 1) + ' ' + caller.qual + ' ' + caller.file + ':' + caller.line + ' / ' + call.file + ':' + call.line + flags);
  for (const t of call.targets) console.log('    -> ' + t.qual + ' ' + t.file + ':' + t.line);
});

if (opt.check) {
  const exp = JSON.parse(readFileSync(opt.check, 'utf8'));
  const fn = new Map(exp.functions.map((f) => [f.key, f.file + ':' + f.line]));
  const bySite = new Map();
  for (const e of exp.edges) (bySite.get(e.site) ?? bySite.set(e.site, []).get(e.site)).push(e);
  const diffs = [];
  if (bySite.size !== picked.length) diffs.push('표본 수: 정답 ' + bySite.size + ', 지금 ' + picked.length);
  picked.forEach(({ caller, call }, i) => {
    const es = bySite.get(i + 1) ?? [];
    const want = { from: caller.file + ':' + caller.line, at: call.file + ':' + call.line, to: call.targets.map((t) => t.file + ':' + t.line).sort().join(' ') };
    const got = { from: es.length ? fn.get(es[0].from) : '', at: es.length ? es[0].at : '', to: es.map((e) => fn.get(e.to)).sort().join(' ') };
    for (const k of Object.keys(want)) if (want[k] !== got[k]) diffs.push('#' + (i + 1) + ' ' + k + ': 정답 ' + got[k] + ', 지금 ' + want[k]);
  });
  console.log(diffs.length ? '다름 ' + diffs.length + '\n' + diffs.join('\n') : '정답 파일의 표본과 같음(' + picked.length + '곳)');
  process.exit(diffs.length ? 1 : 0);
}
