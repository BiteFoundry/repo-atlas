#!/usr/bin/env node
// Real-repository watch (docs/BUILD-GUIDE.md 7장).
// Clones each target in watch/targets.json at its pinned commit into a cache folder outside this repo,
// runs repo-atlas build --report, and compares the numbers with watch/baseline.json.
// Also checks the commands against the hand-written entry points in watch/expected/<target>.json.
// C/C++ targets (`lang: "cpp"`, C3-3) take their pinned commit and their configure and compile
// commands steps from their answer file (watch/cpp/<target>.json, `build`), and are compared with
// it by scripts/cpp-compare.mjs. Every build has its wall time and the peak memory of its process
// tree, with a time limit and, when given, a memory limit.
// Exit codes: 0 all within thresholds, 1 something moved or an expected entry point is missing,
// 2 errors (clone, build, missing baseline).
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const UA = 'repo-atlas-build (generic client)';

const USAGE = `사용법: node scripts/watch.mjs [옵션]
  --targets <파일>     대상 목록 (기본 watch/targets.json)
  --baseline <파일>    기준 수치 (기본 watch/baseline.json)
  --expected <폴더>    진입점 정답 목록 폴더 (기본 watch/expected, 대상마다 <이름>.json)
  --work <폴더>        저장소를 받아 둘 캐시 폴더 (기본 $XDG_CACHE_HOME/repo-atlas-watch, 없으면 ~/.cache/repo-atlas-watch)
  --out <폴더>         데이터, 보고서, 기록을 쓸 폴더 (기본 <work>/out)
  --bin <파일>         repo-atlas 실행 파일 (기본 target/release/repo-atlas)
  --toolchain <이름>   대상 저장소를 색인할 툴체인 (기본 rust-toolchain.toml의 channel)
  --only <a,b>         이 대상만
  --commit <이름=sha>  대상의 커밋을 이번만 바꿈 (여러 번 줄 수 있음)
  --reuse              out 폴더에 같은 커밋의 결과가 있으면 다시 만들지 않음
  --update             기준 수치를 이번 결과로 고쳐 씀
  --all                같은 항목도 표에 모두 보임
  --edge-sample        엣지 확인용 표본(무작위 50개와 대상별, 종류별 층화 표본)을 <out>/edge-sample.json에 씀
  --lang <rust|cpp>    이 언어의 대상만
  --jobs <N>           C/C++ 대상의 파싱 프로세스 수 (기본은 대상의 jobs, 없으면 4)
종료 코드: 0 기준 안, 1 바뀐 수치 있음 또는 정답 목록의 진입점을 놓침, 2 오류`;

function parseArgs(argv) {
  const o = { commits: {}, only: null, update: false, reuse: false, all: false, edgeSample: false, lang: null, jobs: null };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const val = () => {
      const v = argv[++i];
      if (v === undefined) fail(a + ' 뒤에 값이 없음');
      return v;
    };
    switch (a) {
      case '--targets': o.targets = val(); break;
      case '--baseline': o.baseline = val(); break;
      case '--expected': o.expected = val(); break;
      case '--work': o.work = val(); break;
      case '--out': o.out = val(); break;
      case '--bin': o.bin = val(); break;
      case '--toolchain': o.toolchain = val(); break;
      case '--only': o.only = val().split(',').filter(Boolean); break;
      case '--commit': {
        const v = val();
        const m = /^([^=]+)=([0-9a-f]{40})$/.exec(v);
        if (!m) fail('--commit은 이름=40자리 sha: ' + v);
        o.commits[m[1]] = m[2];
        break;
      }
      case '--reuse': o.reuse = true; break;
      case '--update': o.update = true; break;
      case '--all': o.all = true; break;
      case '--edge-sample': o.edgeSample = true; break;
      case '--lang': {
        o.lang = val();
        if (o.lang !== 'rust' && o.lang !== 'cpp') fail('--lang은 rust나 cpp: ' + o.lang);
        break;
      }
      case '--jobs': {
        o.jobs = Number(val());
        if (!Number.isInteger(o.jobs) || o.jobs < 1) fail('--jobs는 1 이상의 정수');
        break;
      }
      case '-h': case '--help': console.log(USAGE); process.exit(0);
      default: fail('모르는 인자: ' + a + '\n' + USAGE);
    }
  }
  return o;
}

function fail(msg) {
  console.error('watch: ' + msg);
  process.exit(2);
}

const inside = (dir, root) => {
  const rel = path.relative(root, dir);
  return rel === '' || (!rel.startsWith('..') && !path.isAbsolute(rel));
};

/** Runs a command, appending its output to the log. Returns {code, out, secs}. */
function run(cmd, args, { cwd, env, log, timeoutMin = 30 }) {
  fs.appendFileSync(log, '\n$ ' + [cmd, ...args].join(' ') + '   (' + cwd + ')\n');
  const t = performance.now();
  const r = spawnSync(cmd, args, {
    cwd,
    env,
    encoding: 'utf8',
    maxBuffer: 1 << 28,
    timeout: timeoutMin * 60_000,
    killSignal: 'SIGKILL',
  });
  const secs = (performance.now() - t) / 1000;
  const out = (r.stdout ?? '') + (r.stderr ?? '');
  fs.appendFileSync(log, out);
  const code = r.error ? (r.error.code === 'ETIMEDOUT' ? 'timeout' : String(r.error.message)) : r.status;
  fs.appendFileSync(log, '[exit ' + code + ', ' + secs.toFixed(1) + 's]\n');
  return { code, out, secs };
}

function step(what, r, okCodes = [0]) {
  if (!okCodes.includes(r.code)) {
    const tail = r.out.trim().split('\n').slice(-15).join('\n');
    throw new Error(what + ' 실패 (종료 ' + r.code + ')\n' + tail);
  }
  return r;
}

/** The process and every descendant (threads' children too), from /proc. */
function processTree(pid) {
  const all = [pid];
  for (let i = 0; i < all.length; i++) {
    let kids = '';
    try {
      for (const t of fs.readdirSync('/proc/' + all[i] + '/task')) kids += fs.readFileSync('/proc/' + all[i] + '/task/' + t + '/children', 'utf8') + ' ';
    } catch {}
    for (const p of kids.split(/\s+/).filter(Boolean)) all.push(Number(p));
  }
  return all;
}
function rssKb(pid, key = 'VmRSS') {
  try {
    return Number(new RegExp(key + ':\\s+(\\d+)').exec(fs.readFileSync('/proc/' + pid + '/status', 'utf8'))?.[1] ?? 0);
  } catch {
    return 0;
  }
}
const loadavg1 = () => Math.round(os.loadavg()[0] * 100) / 100;

/**
 * run() for the build step: the same command and limits, without blocking, so that the resident
 * memory of the process tree is sampled every 200 ms (C3-3). Gives {code, out, secs, mem} with
 * mem = {mainMB, childrenMB, treeMB} peaks (children: rust-analyzer, or the C/C++ parse workers
 * summed) and the 1-minute load average before and after.
 */
function runMeasured(cmd, args, { cwd, env, log, timeoutMin = 30 }) {
  fs.appendFileSync(log, '\n$ ' + [cmd, ...args].join(' ') + '   (' + cwd + ')\n');
  return new Promise((resolve) => {
    const load = [loadavg1()];
    const t = performance.now();
    const ch = spawn(cmd, args, { cwd, env, stdio: ['ignore', 'pipe', 'pipe'] });
    let out = '';
    const keep = (d) => {
      out += d;
      if (out.length > 1 << 27) out = out.slice(-(1 << 26));
      fs.appendFileSync(log, d);
    };
    ch.stdout.on('data', keep);
    ch.stderr.on('data', keep);
    let main = 0;
    let kids = 0;
    let all = 0;
    const sample = () => {
      if (!ch.pid) return;
      const [me, ...rest] = processTree(ch.pid);
      main = Math.max(main, rssKb(me, 'VmHWM'));
      const k = rest.reduce((n, p) => n + rssKb(p), 0);
      kids = Math.max(kids, k);
      all = Math.max(all, k + rssKb(me));
    };
    const iv = setInterval(sample, 200);
    let timedOut = false;
    const kill = setTimeout(() => {
      timedOut = true;
      for (const p of processTree(ch.pid).reverse()) {
        try {
          process.kill(p, 'SIGKILL');
        } catch {}
      }
    }, timeoutMin * 60_000);
    let error = null;
    ch.on('error', (e) => (error = e));
    ch.on('close', (code, signal) => {
      clearInterval(iv);
      clearTimeout(kill);
      const secs = (performance.now() - t) / 1000;
      const c = timedOut ? 'timeout' : error ? String(error.message) : code ?? signal;
      fs.appendFileSync(log, '[exit ' + c + ', ' + secs.toFixed(1) + 's]\n');
      load.push(loadavg1());
      const mb = (kb) => Math.round(kb / 102.4) / 10;
      resolve({ code: c, out, secs, mem: { mainMB: mb(main), childrenMB: mb(kids), treeMB: mb(Math.max(all, main)) }, load });
    });
  });
}

// ---------- numbers ----------

/** Flat metrics from the build report and the data. */
function metricsOf(report, data, checked) {
  const m = {};
  m.files = report.files;
  m.functions = report.functions;
  for (const [k, v] of Object.entries(report.edges ?? {})) m['edges.' + k] = v;
  m.inferredEdges = report.inferredEdges;
  const pct = (x) => Math.round((x ?? 0) * 10000) / 100;
  m.inferredEdgePct = pct(report.inferredEdgeRatio);
  m.callSites = report.callSites?.total ?? 0;
  m.unresolvedCalls = report.unresolvedCalls ?? 0;
  m.unresolvedCallPct = pct(report.unresolvedCallRatio);
  m.condEdges = data.base.edges.filter((e) => e.cond).length;
  m.commands = report.commands;
  for (const c of data.base.commands) m['commandGroups.' + c.group] = (m['commandGroups.' + c.group] ?? 0) + 1;
  m.tests = report.tests;
  for (const t of data.tests ?? []) {
    const k = 'testKinds.' + (t.kind ?? '-');
    m[k] = (m[k] ?? 0) + 1;
  }
  m.testsWithoutEntry = report.testsWithoutEntry;
  m.summaryMissing = report.summaryMissing;
  m.hubs = report.hubs.length;
  m.hubThreshold = report.hubThreshold;
  m.traitDeclarations = report.traitDeclarations;
  m.unreadable = report.unreadable.length;
  m.unparsed = report.unparsed.length;
  m.handlerCandidates = report.handlerCandidates.length;
  const a = report.adapters ?? {};
  for (const k of ['routes', 'rpcs', 'subcommands', 'exports', 'timers', 'unknownMessages']) m['adapters.' + k] = a[k] ?? 0;
  m['adapters.unmatchedRequests'] = (a.unmatchedRequests ?? []).length;
  m['adapters.inlineHandlers'] = (a.inlineHandlers ?? []).length;
  m.configMissingRoots = (report.configMissingRoots ?? []).length;
  m['validate.errors'] = checked.errors.length;
  for (const w of checked.warnings) m['validate.warnings.' + w.code] = (m['validate.warnings.' + w.code] ?? 0) + 1;
  return sortKeys(m);
}

/**
 * Flat metrics of a C/C++ target (C3-3): the build report (BUILD-GUIDE 2.8), the data, validate
 * and the comparison with its answer file (`answer.*`: every count of scripts/cpp-compare.mjs
 * --json, lists by their length).
 */
function cppMetricsOf(report, data, checked, cmp) {
  const m = {};
  m.translationUnits = report.translationUnits;
  m.failedUnits = (report.failedUnits ?? []).length;
  m.unitsWithErrors = report.unitsWithErrors;
  m.files = report.files;
  m.functions = report.functions;
  m.templateFunctions = report.templateFunctions;
  for (const [k, v] of Object.entries(report.edges ?? {})) m['edges.' + k] = v;
  m.inferredEdges = report.inferredEdges;
  const pct = (x) => Math.round((x ?? 0) * 10000) / 100;
  m.inferredEdgePct = pct(report.inferredEdgeRatio);
  m.callSites = report.callSites?.total ?? 0;
  m.unresolvedCalls = report.callSites?.unresolved ?? 0;
  m.unresolvedCallPct = pct(report.unresolvedCallRatio);
  m.commands = report.commands;
  for (const c of data.base.commands) m['commandGroups.' + c.group] = (m['commandGroups.' + c.group] ?? 0) + 1;
  m.tests = (data.tests ?? []).length;
  m.summaryMissing = report.summaryMissing;
  m.hubs = report.hubs.length;
  m.hubThreshold = report.hubThreshold;
  m.unreached = report.unreached;
  const a = report.adapters ?? {};
  for (const k of ['routes', 'rpcs', 'subcommands']) m['adapters.' + k] = a[k] ?? 0;
  m['adapters.unmatchedRequests'] = (a.unmatchedRequests ?? []).length;
  m['adapters.inlineHandlers'] = (a.inlineHandlers ?? []).length;
  m['indirect.sites'] = report.indirect?.sites ?? 0;
  m['indirect.unresolved'] = report.indirect?.unresolved ?? 0;
  m.configMissingRoots = (report.configMissingRoots ?? []).length;
  m['validate.errors'] = checked.errors.length;
  for (const w of checked.warnings) m['validate.warnings.' + w.code] = (m['validate.warnings.' + w.code] ?? 0) + 1;
  const flat = (o, pre) => {
    for (const [k, v] of Object.entries(o ?? {})) {
      if (typeof v === 'number') m[pre + k] = v;
      else if (Array.isArray(v)) m[pre + k] = v.length;
      else if (v && typeof v === 'object') flat(v, pre + k + '.');
    }
  };
  if (cmp) {
    const { expected: _e, data: _d, stages: _s, complete: _c, ok: _o, ...rest } = cmp;
    flat(rest, 'answer.');
  }
  return sortKeys(m);
}

const sortKeys = (o) => Object.fromEntries(Object.entries(o).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)));

const LABELS = {
  files: '파일',
  functions: '함수',
  inferredEdges: '추론 엣지',
  inferredEdgePct: '추론 엣지 비율(%)',
  callSites: '호출식',
  unresolvedCalls: '미해결 호출',
  unresolvedCallPct: '미해결 호출 비율(%)',
  'entrypoints.missing': '진입점 놓침',
  'entrypoints.extra': '진입점 더 찾음',
  'entrypoints.handler': '진입점 핸들러 다름',
  condEdges: '조건이 붙은 엣지',
  commands: '커맨드',
  commandIds: '커맨드 id (바뀐 수)',
  tests: '테스트',
  testsWithoutEntry: '진입 함수 없는 테스트',
  summaryMissing: '요약 없음',
  hubs: '공통 유틸',
  hubThreshold: '공통 유틸 기준(호출 지점)',
  traitDeclarations: '본문 없는 trait 선언',
  unreadable: '읽지 못한 정의',
  unparsed: '구문 분석 못 한 파일',
  handlerCandidates: '핸들러 후보',
  configMissingRoots: 'atlas.toml 시작 함수 없음',
  'adapters.routes': 'HTTP 라우트',
  'adapters.rpcs': 'gRPC 메서드',
  'adapters.subcommands': 'CLI 서브커맨드',
  'adapters.exports': 'FFI 내보내기',
  'adapters.timers': '주기 작업',
  'adapters.unknownMessages': '채널 메시지 타입 모름',
  'adapters.unmatchedRequests': '맞는 라우트 없는 요청',
  'adapters.inlineHandlers': '인라인 핸들러',
  'validate.errors': '검사 오류',
  translationUnits: '번역 단위',
  failedUnits: '읽지 못한 번역 단위',
  unitsWithErrors: '오류가 난 번역 단위',
  templateFunctions: '템플릿 함수',
  unreached: '닿지 않는 함수',
  'indirect.sites': '간접 호출 곳',
  'indirect.unresolved': '대상 없는 간접 호출',
  memoryOver: '메모리 한도 넘음(MB)',
};
function label(k) {
  if (LABELS[k]) return LABELS[k];
  const pre = [['edges.', '엣지 '], ['commandGroups.', '커맨드 묶음 '], ['testKinds.', '테스트 종류 '], ['validate.warnings.', '검사 경고 '], ['answer.', '정답 대조 ']];
  for (const [p, l] of pre) if (k.startsWith(p)) return l + k.slice(p.length);
  return k;
}

/** The threshold for a metric: exact key first, then the longest matching "prefix*" pattern. */
function thresholdFor(key, table) {
  if (table[key]) return table[key];
  let best = null;
  for (const [pat, t] of Object.entries(table)) {
    if (!pat.endsWith('*')) continue;
    const p = pat.slice(0, -1);
    if (key.startsWith(p) && (best === null || p.length > best[0].length)) best = [p, t];
  }
  return best ? best[1] : { abs: 0, rel: 0 };
}

/** Rows comparing now with the baseline. A change is allowed when it is within abs or within rel of the base. */
function compare(now, base, table) {
  const keys = [...new Set([...Object.keys(now.metrics), ...Object.keys(base.metrics)])].sort();
  const rows = [];
  for (const k of keys) {
    const b = base.metrics[k] ?? 0;
    const n = now.metrics[k] ?? 0;
    rows.push(row(k, b, n, n - b, thresholdFor(k, table)));
  }
  const bIds = new Set(base.commandIds);
  const nIds = new Set(now.commandIds);
  const added = [...nIds].filter((x) => !bIds.has(x)).sort();
  const removed = [...bIds].filter((x) => !nIds.has(x)).sort();
  rows.push(row('commandIds', bIds.size, nIds.size, added.length + removed.length, thresholdFor('commandIds', table), true));
  return { rows, added, removed };
}

function row(key, base, now, delta, t, unsigned = false) {
  const d = Math.abs(delta);
  let status = 'same';
  if (d > 0) status = d <= t.abs || d <= t.rel * Math.abs(base) ? 'allowed' : 'moved';
  return { key, base, now, delta, unsigned, abs: t.abs, rel: t.rel, status };
}

// ---------- expected entry points ----------

/**
 * Compares the data's commands and the report's inline handlers with a hand-written list
 * (watch/expected/<target>.json). An entry with `id` must be a command whose root is `handler`;
 * an entry with `inline` must be that line of `adapters.inlineHandlers`.
 */
function checkEntries(expected, data, report) {
  const cmds = new Map(data.base.commands.map((c) => [c.id, c]));
  const inline = report.adapters?.inlineHandlers ?? [];
  const out = { expected: expected.entries.length, commands: 0, inline: 0, found: 0, missing: [], extra: [], handler: [], outOfScope: (expected.outOfScope ?? []).length };
  const ids = new Set();
  const lines = new Set();
  for (const e of expected.entries) {
    if (e.inline !== undefined) {
      out.inline++;
      lines.add(e.inline);
      if (inline.includes(e.inline)) out.found++;
      else out.missing.push(e.inline + ' (인라인)');
      continue;
    }
    out.commands++;
    ids.add(e.id);
    const c = cmds.get(e.id);
    if (!c) out.missing.push(e.id + (e.handler ? ' → ' + e.handler : ''));
    else if (e.handler && c.root !== e.handler) out.handler.push(e.id + ': 정답 ' + e.handler + ', 지금 ' + c.root);
    else out.found++;
  }
  for (const c of data.base.commands) if (!ids.has(c.id)) out.extra.push(c.id + ' → ' + c.root);
  for (const l of inline) if (!lines.has(l)) out.extra.push(l + ' (인라인)');
  return out;
}

// ---------- edge sample ----------

const SAMPLE_SEED = 20261125;
/** mulberry32: the same sequence on every machine. */
function prng(seed) {
  let s = seed >>> 0;
  return () => {
    s = (s + 0x6d2b79f5) >>> 0;
    let t = s;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}
function shuffled(list, rnd) {
  const a = list.slice();
  for (let i = a.length - 1; i > 0; i--) {
    const j = Math.floor(rnd() * (i + 1));
    [a[i], a[j]] = [a[j], a[i]];
  }
  return a;
}
const fnv = (s) => {
  let h = 2166136261;
  for (const ch of s) h = Math.imul(h ^ ch.charCodeAt(0), 16777619) >>> 0;
  return h;
};
/** Per stratum (target, kind) at most this many edges. */
const STRATA = { call: 8, dyn: 4, spawn: 99, chan: 99, net: 99, mw: 4 };

/**
 * Edges to check by hand against the source (docs/BUILD-GUIDE.md 6장): 50 drawn from all the
 * targets' edges together, and per target and kind a stratum (every spawn, chan and net edge).
 * Each comes with the lines of the calling function that name the callee.
 */
function edgeSample(datas) {
  const all = [];
  for (const [name, d] of datas) for (const e of d.base.edges) all.push({ target: name, ...e });
  const uniform = shuffled(all, prng(SAMPLE_SEED)).slice(0, 50);
  const strata = [];
  for (const [name, d] of datas) {
    for (const [kind, n] of Object.entries(STRATA)) {
      const list = d.base.edges.filter((e) => e.kind === kind);
      // one generator per stratum, so that one stratum changing does not move the others
      for (const e of shuffled(list, prng(fnv(name + '/' + kind) ^ SAMPLE_SEED)).slice(0, n)) strata.push({ target: name, ...e });
    }
  }
  const fns = new Map(datas.map(([name, d]) => [name, new Map(d.base.functions.map((f) => [f.id, f]))]));
  const sheet = (e, i) => {
    const a = fns.get(e.target).get(e.from);
    const b = fns.get(e.target).get(e.to);
    const short = b.name.replace(/ \(.*\)$/, '').split('::').pop();
    const lines = a.code.split('\n').map((l, k) => [a.line + k, l.trim()]).filter(([, l]) => l.includes(short));
    return { n: i + 1, ...e, fromAt: a.file + ':' + a.line, toAt: b.file + ':' + b.line, lines: lines.slice(0, 6).map(([n, l]) => n + ': ' + l.slice(0, 160)) };
  };
  return { seed: SAMPLE_SEED, edges: all.length, uniform: uniform.map(sheet), stratified: strata.map(sheet) };
}

// ---------- tables ----------

const STATUS = { same: '같음', allowed: '허용', moved: '바뀜' };

/** Display width: Hangul and other wide characters count as two columns. */
function width(s) {
  let w = 0;
  for (const ch of s) {
    const c = ch.codePointAt(0);
    w += (c >= 0x1100 && c <= 0x115f) || (c >= 0x2e80 && c <= 0xa4cf) || (c >= 0xac00 && c <= 0xd7a3) || (c >= 0xf900 && c <= 0xfaff) || (c >= 0xff00 && c <= 0xff60) ? 2 : 1;
  }
  return w;
}
const pad = (s, n, right) => (right ? ' '.repeat(Math.max(0, n - width(s))) + s : s + ' '.repeat(Math.max(0, n - width(s))));

function textTable(head, body, right) {
  const cols = head.map((h, i) => Math.max(width(h), ...body.map((r) => width(r[i]))));
  const line = (r) => r.map((c, i) => pad(c, cols[i], right[i])).join('  ').trimEnd();
  return [line(head), cols.map((n) => '-'.repeat(n)).join('  '), ...body.map(line)].join('\n');
}
const mdTable = (head, body) =>
  ['| ' + head.join(' | ') + ' |', '|' + head.map(() => '---').join('|') + '|', ...body.map((r) => '| ' + r.map((c) => c.replaceAll('|', '\\|')).join(' | ') + ' |')].join('\n');

const fmtDelta = (r) => (r.delta === 0 ? '0' : r.unsigned ? String(r.delta) : (r.delta > 0 ? '+' : '') + r.delta);
const fmtLimit = (r) => (r.abs === 0 && r.rel === 0 ? '0' : r.abs + ' 또는 ' + +(r.rel * 100).toFixed(2) + '%');
const HEAD = ['항목', '키', '기준', '지금', '차이', '허용', '판정'];
const RIGHT = [false, false, true, true, true, true, false];
const cells = (r) => [label(r.key), r.key, String(r.base), String(r.now), fmtDelta(r), fmtLimit(r), STATUS[r.status]];
const secs = (s) => (s === undefined || s === null ? '-' : s.toFixed(1) + '초');

// ---------- main ----------

const opt = parseArgs(process.argv.slice(2));
const targetsPath = path.resolve(opt.targets ?? path.join(ROOT, 'watch/targets.json'));
const baselinePath = path.resolve(opt.baseline ?? path.join(ROOT, 'watch/baseline.json'));
const cache = process.env.XDG_CACHE_HOME || path.join(os.homedir(), '.cache');
const work = path.resolve(opt.work ?? path.join(cache, 'repo-atlas-watch'));
const out = path.resolve(opt.out ?? path.join(work, 'out'));
const bin = path.resolve(opt.bin ?? path.join(ROOT, 'target/release/repo-atlas'));
for (const [what, dir] of [['--work', work], ['--out', out]]) {
  if (inside(fs.existsSync(dir) ? fs.realpathSync(dir) : dir, fs.realpathSync(ROOT))) {
    fail(what + ' 폴더가 이 저장소 안에 있음: ' + dir + '. 대상 저장소의 코드가 커밋되지 않게 저장소 밖을 쓸 것');
  }
}
if (!fs.existsSync(bin)) fail('repo-atlas 실행 파일이 없음: ' + bin + ' (cargo build --release -p atlas-cli)');

const config = JSON.parse(fs.readFileSync(targetsPath, 'utf8'));
const expectedDir = path.resolve(opt.expected ?? path.join(ROOT, 'watch/expected'));
const baseline = fs.existsSync(baselinePath) ? JSON.parse(fs.readFileSync(baselinePath, 'utf8')) : { schema: 'repo-atlas-watch/1', targets: {} };
/** Time limit (minutes; the build is killed) and memory limit (MB of the process tree; over it the
 * target counts as moved) of a target: its own, else `limits.<lang>` of targets.json. */
function limitOf(t) {
  const d = config.limits?.[t.lang ?? 'rust'] ?? {};
  return { minutes: t.timeoutMinutes ?? d.minutes ?? 40, memoryMB: t.memoryLimitMB ?? d.memoryMB ?? null };
}
const mbText = (x) => (x === undefined || x === null ? '-' : x >= 1024 ? (x / 1024).toFixed(2) + 'GB' : Math.round(x) + 'MB');

let targets = config.targets;
if (opt.lang) targets = targets.filter((t) => (t.lang ?? 'rust') === opt.lang);
if (opt.only) {
  const unknown = opt.only.filter((n) => !targets.some((t) => t.name === n));
  if (unknown.length) fail('대상 목록에 없음: ' + unknown.join(', '));
  targets = targets.filter((t) => opt.only.includes(t.name));
}
// C/C++ targets (C3-3): url, commit and build steps come from the answer file
for (const t of targets) {
  if (t.lang !== 'cpp') continue;
  const file = path.resolve(ROOT, t.answer ?? path.join('watch/cpp', t.name + '.json'));
  if (!fs.existsSync(file)) fail(t.name + '의 정답 파일이 없음: ' + file);
  t.answerFile = file;
  const a = JSON.parse(fs.readFileSync(file, 'utf8'));
  t.url ??= a.url;
  t.commit ??= a.commit;
  t.steps ??= (a.build?.steps ?? []).filter((x) => !/^git\b.*\bclone\b/.test(x));
  t.compileCommands ??= /^[^\s(]+/.exec(a.build?.compileCommands ?? '')?.[0] ?? 'compile_commands.json';
}
for (const n of Object.keys(opt.commits)) if (!targets.some((t) => t.name === n)) fail('--commit의 대상이 목록에 없음: ' + n);
if (opt.update && Object.keys(opt.commits).length) fail('--update와 --commit은 함께 쓰지 않음. 커밋을 바꾸려면 targets.json의 commit을 고칠 것');

const toolchainFile = fs.readFileSync(path.join(ROOT, 'rust-toolchain.toml'), 'utf8');
const toolchain = opt.toolchain ?? /channel\s*=\s*"([^"]+)"/.exec(toolchainFile)?.[1];
const env = { ...process.env, CARGO_HTTP_USER_AGENT: UA, GIT_HTTP_USER_AGENT: UA, CARGO_TERM_COLOR: 'never', GIT_TERMINAL_PROMPT: '0' };
if (toolchain) env.RUSTUP_TOOLCHAIN = toolchain;

fs.mkdirSync(path.join(work, 'repos'), { recursive: true });
fs.mkdirSync(out, { recursive: true });
const toolLog = path.join(out, 'tool.log');
fs.writeFileSync(toolLog, '');
const raVersion = run('rust-analyzer', ['--version'], { cwd: work, env, log: toolLog }).out.trim();
const atlasSha = run('git', ['rev-parse', '--short=12', 'HEAD'], { cwd: ROOT, env, log: toolLog }).out.trim() || '?';
const tool = { repoAtlas: atlasSha, toolchain: toolchain ?? '?', rustAnalyzer: raVersion };

console.log('repo-atlas ' + atlasSha + ', 툴체인 ' + tool.toolchain + ', ' + raVersion);
console.log('작업 폴더 ' + work + ', 결과 ' + out + '\n');

const results = [];
for (const t of targets) {
  const commit = opt.commits[t.name] ?? t.commit;
  const cpp = t.lang === 'cpp';
  const r = { name: t.name, lang: t.lang ?? 'rust', url: t.url, dir: t.dir ?? '.', commit, pinned: t.commit, times: {}, status: 'ok' };
  results.push(r);
  const log = path.join(out, t.name + '.log');
  fs.writeFileSync(log, '');
  const dataFile = path.join(out, t.name + '.json');
  const reportFile = path.join(out, t.name + '.report.json');
  const repoDir = path.join(work, 'repos', t.name);
  const wsDir = path.join(repoDir, t.dir ?? '.');
  process.stdout.write('[' + t.name + '] ' + commit.slice(0, 12) + ' ');
  try {
    if (!/^[0-9a-f]{40}$/.test(commit)) throw new Error('commit은 40자리 sha여야 함: ' + commit);
    const stamp = dataFile + '.commit';
    const reusable = opt.reuse && fs.existsSync(dataFile) && fs.existsSync(reportFile) && fs.existsSync(stamp) && fs.readFileSync(stamp, 'utf8').trim() === commit;
    // 1. clone (shallow, only the pinned commit)
    const t0 = performance.now();
    if (!fs.existsSync(path.join(repoDir, '.git'))) {
      fs.mkdirSync(repoDir, { recursive: true });
      step('git init', run('git', ['init', '-q'], { cwd: repoDir, env, log }));
      step('git remote', run('git', ['remote', 'add', 'origin', t.url], { cwd: repoDir, env, log }));
    }
    const have = run('git', ['cat-file', '-e', commit + '^{commit}'], { cwd: repoDir, env, log }).code === 0;
    if (!have) step('git fetch', run('git', ['fetch', '-q', '--depth', '1', '--no-tags', 'origin', commit], { cwd: repoDir, env, log, timeoutMin: 15 }));
    step('git checkout', run('git', ['-c', 'advice.detachedHead=false', 'checkout', '-q', '--force', commit], { cwd: repoDir, env, log }));
    // C/C++: the build folder of the same commit and steps stays (BUILD-GUIDE 7.7)
    const ccFile = cpp ? path.join(repoDir, t.compileCommands) : null;
    const stepsStamp = cpp ? path.join(work, 'repos', t.name + '.steps.json') : null;
    const stepsKey = cpp ? JSON.stringify({ commit, steps: t.steps }) : null;
    const prepared = cpp && fs.existsSync(ccFile) && fs.existsSync(stepsStamp) && fs.readFileSync(stepsStamp, 'utf8') === stepsKey;
    if (!prepared) step('git clean', run('git', ['clean', '-fdq'], { cwd: repoDir, env, log }));
    r.times.clone = (performance.now() - t0) / 1000;
    r.cached = have;
    r.date = run('git', ['show', '-s', '--format=%cI', 'HEAD'], { cwd: repoDir, env, log }).out.trim();
    r.title = run('git', ['show', '-s', '--format=%s', 'HEAD'], { cwd: repoDir, env, log }).out.trim();
    if (reusable) {
      r.reused = true;
    } else if (cpp) {
      // 2. configure and compile commands: the answer file's build steps, in the repository
      const t1 = performance.now();
      if (!prepared) {
        fs.rmSync(stepsStamp, { force: true });
        for (const x of t.steps) step(x, run('sh', ['-c', x], { cwd: repoDir, env, log, timeoutMin: t.stepMinutes ?? 30 }));
        if (!fs.existsSync(ccFile)) throw new Error('빌드 단계가 컴파일 명령을 만들지 않음: ' + ccFile);
        fs.writeFileSync(stepsStamp, stepsKey);
      }
      r.times.fetch = (performance.now() - t1) / 1000;
      r.prepared = prepared;
      // 3. index, extract, check
      for (const f of [dataFile, reportFile, stamp]) fs.rmSync(f, { force: true });
      r.jobs = opt.jobs ?? t.jobs ?? 4;
      const args = ['build', repoDir, '--lang', 'cpp', '--compile-commands', ccFile, '--out', dataFile, '--report', reportFile, '--name', t.name, '--jobs', String(r.jobs)];
      if (t.config) args.push('--config', path.join(repoDir, t.config));
      const b = step('repo-atlas build', await runMeasured(bin, args, { cwd: repoDir, env, log, timeoutMin: limitOf(t).minutes }), [0, 1]);
      r.times.build = b.secs;
      r.mem = b.mem;
      r.load = b.load;
      r.buildExit = b.code;
      const tm = (k) => {
        const m = new RegExp(k + ' ([0-9.]+)초').exec(b.out);
        return m ? Number(m[1]) : undefined;
      };
      r.times.index = tm('파싱');
      r.times.extract = tm('합치기');
      if (!fs.existsSync(dataFile) || !fs.existsSync(reportFile)) throw new Error('repo-atlas build가 데이터나 보고서를 쓰지 않음 (종료 ' + b.code + ')\n' + b.out.trim().split('\n').slice(-15).join('\n'));
      fs.writeFileSync(stamp, commit + '\n');
    } else {
      // 2. dependencies (the target's own Cargo.lock)
      const locked = t.locked !== false && fs.existsSync(path.join(wsDir, 'Cargo.lock'));
      r.times.fetch = step('cargo fetch', run('cargo', ['fetch', ...(locked ? ['--locked'] : [])], { cwd: wsDir, env, log, timeoutMin: 20 })).secs;
      // 3. index, extract, check
      for (const f of [dataFile, reportFile, stamp]) fs.rmSync(f, { force: true });
      const args = ['build', wsDir, '--out', dataFile, '--report', reportFile, '--name', t.name];
      if (t.config) args.push('--config', path.join(repoDir, t.config));
      const b = step('repo-atlas build', await runMeasured(bin, args, { cwd: wsDir, env, log, timeoutMin: limitOf(t).minutes }), [0, 1]);
      r.times.build = b.secs;
      r.mem = b.mem;
      r.load = b.load;
      r.buildExit = b.code;
      const tm = (k) => {
        const m = new RegExp(k + ' ([0-9.]+)초').exec(b.out);
        return m ? Number(m[1]) : undefined;
      };
      r.times.index = tm('색인');
      r.times.extract = tm('추출');
      if (!fs.existsSync(dataFile) || !fs.existsSync(reportFile)) throw new Error('repo-atlas build가 데이터나 보고서를 쓰지 않음 (종료 ' + b.code + ')\n' + b.out.trim().split('\n').slice(-15).join('\n'));
      fs.writeFileSync(stamp, commit + '\n');
    }
    const v = run(bin, ['validate', '--format', 'json', dataFile], { cwd: out, env, log });
    if (v.code !== 0 && v.code !== 1) throw new Error('repo-atlas validate 실패 (종료 ' + v.code + ')');
    const checked = JSON.parse(v.out.slice(v.out.indexOf('{')));
    const report = JSON.parse(fs.readFileSync(reportFile, 'utf8'));
    const data = JSON.parse(fs.readFileSync(dataFile, 'utf8'));
    let metrics;
    if (cpp) {
      // 4. the answer file, every stage (watch/cpp/README.md 2장)
      const cmpFile = path.join(out, t.name + '.compare.json');
      fs.rmSync(cmpFile, { force: true });
      const c = run(process.execPath, [path.join(ROOT, 'scripts/cpp-compare.mjs'), t.answerFile, dataFile, '--report', reportFile, '--stage', 'all', '--json', cmpFile, '--quiet'], { cwd: out, env, log });
      if ((c.code !== 0 && c.code !== 1) || !fs.existsSync(cmpFile)) throw new Error('cpp-compare 실패 (종료 ' + c.code + ')\n' + c.out.trim().split('\n').slice(-15).join('\n'));
      const cmp = JSON.parse(fs.readFileSync(cmpFile, 'utf8'));
      r.answer = { file: path.relative(ROOT, t.answerFile), ok: cmp.ok, counts: answerCounts(cmp) };
      metrics = cppMetricsOf(report, data, checked, cmp);
    } else metrics = metricsOf(report, data, checked);
    const expFile = path.join(expectedDir, t.name + '.json');
    if (!cpp && fs.existsSync(expFile)) {
      const expected = JSON.parse(fs.readFileSync(expFile, 'utf8'));
      r.entry = checkEntries(expected, data, report);
      r.entry.commit = expected.commit;
      metrics['entrypoints.missing'] = r.entry.missing.length;
      metrics['entrypoints.extra'] = r.entry.extra.length;
      metrics['entrypoints.handler'] = r.entry.handler.length;
    }
    r.metrics = sortKeys(metrics);
    r.commandIds = data.base.commands.map((c) => c.id).sort();
    const tt = r.times;
    console.log(
      (r.reused ? '(이전 결과를 씀) ' : '') + '받기 ' + secs(tt.clone) + (r.cached ? '(캐시)' : '') + ', ' + (cpp ? '빌드 준비 ' : '의존성 ') + secs(tt.fetch) + (r.prepared ? '(캐시)' : '') + ', ' + (cpp ? '파싱 ' : '색인 ') + secs(tt.index) + ', ' + (cpp ? '합치기 ' : '추출 ') + secs(tt.extract) + ', build 전체 ' + secs(tt.build) + (r.mem ? ', 최대 메모리 ' + mbText(r.mem.treeMB) + ', 부하 ' + r.load.join('→') : ''),
    );
  } catch (e) {
    r.status = 'error';
    r.error = String(e.message ?? e);
    console.log('오류');
    console.log('  ' + r.error.replaceAll('\n', '\n  ') + '\n  기록: ' + log);
  }
}

/** found/expected of each part of a cpp-compare result (C3-3). */
function answerCounts(cmp) {
  const parts = [['functions', '함수'], ['edges', '엣지'], ['commands', '커맨드'], ['tests', '시험'], ['api', '공개 API'], ['signals', '신호 처리기'], ['routes', '라우트'], ['indirect', '간접 엣지']];
  const out = [];
  for (const [k, l] of parts) if (cmp[k] && typeof cmp[k].expected === 'number') out.push(l + ' ' + cmp[k].found + '/' + cmp[k].expected);
  if (cmp.edges?.sites) out.push('호출 표본 ' + cmp.edges.sites.found + '/' + cmp.edges.sites.expected);
  if (cmp.commands && typeof cmp.commands.inlineFound === 'number' && cmp.commands.inlineFound + cmp.commands.inlineMissing > 0) out.push('인라인 ' + cmp.commands.inlineFound + '/' + (cmp.commands.inlineFound + cmp.commands.inlineMissing));
  return out;
}

/** Lines about the expected entry points of one target. */
function entryLines(r) {
  if (r.answer) {
    const m = r.metrics ?? {};
    const bad = ['answer.functions.missing', 'answer.edges.missing', 'answer.edges.kindDiff', 'answer.commands.missing', 'answer.commands.inlineMissing'].reduce((n, k) => n + (m[k] ?? 0), 0);
    return ['정답 대조 (' + r.answer.file + ', 모든 단계): ' + r.answer.counts.join(', ') + (r.answer.ok ? '' : '. 놓치거나 다른 것 ' + bad + '개는 기준 수치(answer.*)와 맞춤')];
  }
  const e = r.entry;
  if (!e) return r.metrics ? ['진입점 정답 목록 없음 (' + path.join(path.relative(ROOT, expectedDir) || '.', r.name + '.json') + ')'] : [];
  const out = ['진입점: 정답 ' + e.expected + '개(커맨드 ' + e.commands + ', 인라인 ' + e.inline + ') 중 찾음 ' + e.found + ', 놓침 ' + e.missing.length + ', 핸들러 다름 ' + e.handler.length + ', 더 찾음 ' + e.extra.length + (e.outOfScope ? ', 범위 밖으로 둔 것 ' + e.outOfScope : '')];
  if (e.commit && e.commit !== r.commit) out.push('정답 목록은 커밋 ' + e.commit.slice(0, 12) + '에서 쓴 것');
  for (const [k, l] of [['missing', '놓침'], ['handler', '핸들러 다름'], ['extra', '더 찾음']]) for (const x of e[k]) out.push(l + ': ' + x);
  return out;
}

// ---------- compare ----------

const thresholds = config.thresholds ?? {};
const text = [];
const md = ['# repo-atlas 실제 저장소 감시', '', 'repo-atlas `' + atlasSha + '`, 툴체인 ' + tool.toolchain + ', ' + raVersion, ''];
const summary = [];
for (const r of results) {
  const t = config.targets.find((x) => x.name === r.name);
  const base = baseline.targets?.[r.name];
  const head = r.name + '  ' + r.commit.slice(0, 12) + (r.date ? ' (' + r.date.slice(0, 10) + ')' : '') + (r.title ? '  ' + r.title : '');
  text.push('== ' + head);
  md.push('## ' + head.replaceAll('  ', ' '), '');
  if (r.status === 'error') {
    text.push('오류: ' + r.error.split('\n')[0], '');
    md.push('오류: ' + r.error.split('\n')[0], '');
    summary.push([r.name, r.commit.slice(0, 12), '오류', '-', '-']);
    continue;
  }
  if (!base) {
    entryLines(r).forEach((l) => (text.push(l), md.push('- ' + l)));
    r.status = opt.update ? 'new' : 'error';
    const m = '기준 수치가 없음' + (opt.update ? '. 새로 씀' : '. --update로 만들 것');
    if (!opt.update) r.error = m;
    text.push(m, '');
    md.push(m, '');
    summary.push([r.name, r.commit.slice(0, 12), opt.update ? '새 기준' : '오류', String(Object.keys(r.metrics).length), '-']);
    continue;
  }
  const c = compare(r, base, { ...thresholds, ...(t.thresholds ?? {}) });
  if (base.commit !== r.commit) c.rows.unshift({ key: 'commit', base: base.commit.slice(0, 12), now: r.commit.slice(0, 12), delta: 0, abs: 0, rel: 0, status: 'moved', commit: true });
  const memLimit = limitOf(t).memoryMB;
  if (memLimit && r.mem && r.mem.treeMB > memLimit) c.rows.unshift({ key: 'memoryLimit', base: memLimit, now: r.mem.treeMB, delta: 0, abs: 0, rel: 0, status: 'moved', memory: true });
  r.rows = c.rows;
  r.added = c.added;
  r.removed = c.removed;
  const moved = c.rows.filter((x) => x.status === 'moved');
  const changed = c.rows.filter((x) => x.status !== 'same');
  if (!opt.update) r.status = moved.length ? 'moved' : 'ok';
  const shown = opt.all ? c.rows : changed;
  const cellsOf = (x) => (x.commit ? ['커밋', 'commit', x.base, x.now, '-', '0', STATUS.moved] : x.memory ? ['최대 메모리(한도)', 'memoryLimit', mbText(x.base), mbText(x.now), '-', '-', STATUS.moved] : cells(x));
  if (shown.length) {
    text.push(textTable(HEAD, shown.map(cellsOf), RIGHT));
    md.push(mdTable(HEAD, shown.map(cellsOf)));
  }
  const tail = [];
  if (!changed.length) tail.push('모든 항목이 기준과 같음 (' + c.rows.length + '개)');
  else tail.push('항목 ' + c.rows.length + '개 중 바뀜 ' + moved.length + ', 허용 ' + (changed.length - moved.length));
  if (c.added.length) tail.push('새 커맨드: ' + c.added.slice(0, 12).join(', ') + (c.added.length > 12 ? ' 외 ' + (c.added.length - 12) : ''));
  if (c.removed.length) tail.push('없어진 커맨드: ' + c.removed.slice(0, 12).join(', ') + (c.removed.length > 12 ? ' 외 ' + (c.removed.length - 12) : ''));
  if (base.tool?.rustAnalyzer && base.tool.rustAnalyzer !== raVersion) tail.push('기준을 만든 rust-analyzer: ' + base.tool.rustAnalyzer);
  tail.push(...entryLines(r));
  text.push(...tail, '');
  md.push('', ...tail.map((l) => '- ' + l), '');
  summary.push([r.name, r.commit.slice(0, 12), opt.update ? '기준 고침' : moved.length ? '바뀜' : '통과', String(c.rows.length), String(moved.length)]);
}

const timeHead = ['대상', '받기', '의존성', '색인', '추출', 'build 전체', '최대 메모리', '부하(1분)'];
const entryHead = ['대상', '정답', '커맨드', '인라인', '찾음', '놓침', '핸들러 다름', '더 찾음', '범위 밖'];
const entryRows = results.filter((r) => r.entry).map((r) => [r.name, ...['expected', 'commands', 'inline', 'found'].map((k) => String(r.entry[k])), ...['missing', 'handler', 'extra'].map((k) => String(r.entry[k].length)), String(r.entry.outOfScope)]);
const loadText = (r) => (r.load ? r.load.join('→') : '-');
const timeRows = results.filter((r) => r.lang !== 'cpp').map((r) => [r.name, secs(r.times.clone) + (r.cached ? '(캐시)' : ''), secs(r.times.fetch), secs(r.times.index), secs(r.times.extract), secs(r.times.build), mbText(r.mem?.treeMB), loadText(r)]);
// C/C++ (C3-3): the build folder's steps, libclang parsing, merging; memory of the main process,
// of the parse processes together, of the whole tree, and the target's limits
const cppTimeHead = ['대상', '받기', '빌드 준비', '파싱', '합치기', 'build 전체', '프로세스', '본 프로세스', '파싱 프로세스 합', '최대 메모리', '한도', '부하(1분)'];
const cppTimeRows = results
  .filter((r) => r.lang === 'cpp')
  .map((r) => {
    const l = limitOf(config.targets.find((x) => x.name === r.name));
    return [r.name, secs(r.times.clone) + (r.cached ? '(캐시)' : ''), secs(r.times.fetch) + (r.prepared ? '(캐시)' : ''), secs(r.times.index), secs(r.times.extract), secs(r.times.build), String(r.jobs ?? '-'), mbText(r.mem?.mainMB), mbText(r.mem?.childrenMB), mbText(r.mem?.treeMB), l.minutes + '분' + (l.memoryMB ? ', ' + mbText(l.memoryMB) : ''), loadText(r)];
  });
const answerHead = ['대상', '정답 파일', '대조 (모든 단계)'];
const answerRows = results.filter((r) => r.answer).map((r) => [r.name, r.answer.file, r.answer.counts.join(', ')]);
const sumHead = ['대상', '커밋', '결과', '항목', '바뀜'];
console.log(text.join('\n'));
console.log(textTable(sumHead, summary, [false, false, false, true, true]));
if (entryRows.length) console.log('\n진입점 (정답 목록 대비)\n' + textTable(entryHead, entryRows, [false, true, true, true, true, true, true, true, true]));
if (answerRows.length) console.log('\nC/C++ 정답 대조\n' + textTable(answerHead, answerRows, [false, false, false]));
if (timeRows.length) console.log('\n' + textTable(timeHead, timeRows, [false, true, true, true, true, true, true, false]));
if (cppTimeRows.length) console.log('\nC/C++ 시간과 메모리\n' + textTable(cppTimeHead, cppTimeRows, [false, true, true, true, true, true, true, true, true, true, false, false]));
md.push('## 요약', '', mdTable(sumHead, summary), '');
if (entryRows.length) md.push('## 진입점 (정답 목록 대비)', '', mdTable(entryHead, entryRows), '');
if (answerRows.length) md.push('## C/C++ 정답 대조', '', mdTable(answerHead, answerRows), '');
if (timeRows.length) md.push('## 시간', '', mdTable(timeHead, timeRows), '');
if (cppTimeRows.length) md.push('## C/C++ 시간과 메모리', '', mdTable(cppTimeHead, cppTimeRows), '');

if (opt.edgeSample) {
  const datas = results.filter((r) => r.metrics).map((r) => [r.name, JSON.parse(fs.readFileSync(path.join(out, r.name + '.json'), 'utf8'))]);
  const s = edgeSample(datas);
  const file = path.join(out, 'edge-sample.json');
  fs.writeFileSync(file, JSON.stringify(s, null, 1) + '\n');
  console.log('\n엣지 표본: 전체 ' + s.edges + '개 중 무작위 ' + s.uniform.length + '개, 층화 ' + s.stratified.length + '개 → ' + file);
}

const errors = results.filter((r) => r.status === 'error').length;
const movedCount = results.filter((r) => r.status === 'moved').length;
const entryFails = results.filter((r) => r.entry && (r.entry.missing.length || r.entry.handler.length)).length;
const exit = errors ? 2 : movedCount || entryFails ? 1 : 0;

if (opt.update) {
  const next = { ...(baseline.targets ?? {}) };
  for (const r of results) {
    if (!r.metrics) continue;
    next[r.name] = { commit: r.commit, date: r.date, tool, metrics: r.metrics, commandIds: r.commandIds };
  }
  const ordered = Object.fromEntries(config.targets.filter((t) => next[t.name]).map((t) => [t.name, next[t.name]]));
  fs.writeFileSync(baselinePath, JSON.stringify({ schema: 'repo-atlas-watch/1', targets: ordered }, null, 2) + '\n');
  console.log('\n기준 수치를 고쳐 씀: ' + baselinePath);
}

const verdict = exit === 2 ? '오류 (종료 2)' : exit === 1 ? (movedCount ? '바뀐 수치 있음' : '') + (movedCount && entryFails ? ', ' : '') + (entryFails ? '진입점 놓침' : '') + ' (종료 1)' : opt.update ? '기준 고침 (종료 0)' : '기준 안 (종료 0)';
console.log('\n결과: ' + verdict);
md.push('결과: ' + verdict, '');
fs.writeFileSync(path.join(out, 'watch-report.md'), md.join('\n'));
fs.writeFileSync(path.join(out, 'watch-report.json'), JSON.stringify({ schema: 'repo-atlas-watch-report/1', tool, exit, update: opt.update, targets: results }, null, 2) + '\n');
if (process.env.GITHUB_STEP_SUMMARY) fs.appendFileSync(process.env.GITHUB_STEP_SUMMARY, md.join('\n') + '\n');
process.exit(exit);
