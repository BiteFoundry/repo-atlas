#!/usr/bin/env node
// Real-repository watch (docs/BUILD-GUIDE.md 7장).
// Clones each target in watch/targets.json at its pinned commit into a cache folder outside this repo,
// runs repo-atlas build --report, and compares the numbers with watch/baseline.json.
// Exit codes: 0 all within thresholds, 1 something moved, 2 errors (clone, build, missing baseline).
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const UA = 'repo-atlas-build (generic client)';

const USAGE = `사용법: node scripts/watch.mjs [옵션]
  --targets <파일>     대상 목록 (기본 watch/targets.json)
  --baseline <파일>    기준 수치 (기본 watch/baseline.json)
  --work <폴더>        저장소를 받아 둘 캐시 폴더 (기본 $XDG_CACHE_HOME/repo-atlas-watch, 없으면 ~/.cache/repo-atlas-watch)
  --out <폴더>         데이터, 보고서, 기록을 쓸 폴더 (기본 <work>/out)
  --bin <파일>         repo-atlas 실행 파일 (기본 target/release/repo-atlas)
  --toolchain <이름>   대상 저장소를 색인할 툴체인 (기본 rust-toolchain.toml의 channel)
  --only <a,b>         이 대상만
  --commit <이름=sha>  대상의 커밋을 이번만 바꿈 (여러 번 줄 수 있음)
  --reuse              out 폴더에 같은 커밋의 결과가 있으면 다시 만들지 않음
  --update             기준 수치를 이번 결과로 고쳐 씀
  --all                같은 항목도 표에 모두 보임
종료 코드: 0 기준 안, 1 바뀐 수치 있음, 2 오류`;

function parseArgs(argv) {
  const o = { commits: {}, only: null, update: false, reuse: false, all: false };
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

// ---------- numbers ----------

/** Flat metrics from the build report and the data. */
function metricsOf(report, data, checked) {
  const m = {};
  m.files = report.files;
  m.functions = report.functions;
  for (const [k, v] of Object.entries(report.edges ?? {})) m['edges.' + k] = v;
  m.inferredEdges = report.inferredEdges;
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

const sortKeys = (o) => Object.fromEntries(Object.entries(o).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)));

const LABELS = {
  files: '파일',
  functions: '함수',
  inferredEdges: '추론 엣지',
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
};
function label(k) {
  if (LABELS[k]) return LABELS[k];
  const pre = [['edges.', '엣지 '], ['commandGroups.', '커맨드 묶음 '], ['testKinds.', '테스트 종류 '], ['validate.warnings.', '검사 경고 ']];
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
const baseline = fs.existsSync(baselinePath) ? JSON.parse(fs.readFileSync(baselinePath, 'utf8')) : { schema: 'repo-atlas-watch/1', targets: {} };
let targets = config.targets;
if (opt.only) {
  const unknown = opt.only.filter((n) => !targets.some((t) => t.name === n));
  if (unknown.length) fail('대상 목록에 없음: ' + unknown.join(', '));
  targets = targets.filter((t) => opt.only.includes(t.name));
}
for (const n of Object.keys(opt.commits)) if (!targets.some((t) => t.name === n)) fail('--commit의 대상이 목록에 없음: ' + n);
if (opt.update && Object.keys(opt.commits).length) fail('--update와 --commit은 함께 쓰지 않음. 커밋을 바꾸려면 targets.json의 commit을 고칠 것');

const toolchainFile = fs.readFileSync(path.join(ROOT, 'rust-toolchain.toml'), 'utf8');
const toolchain = opt.toolchain ?? /channel\s*=\s*"([^"]+)"/.exec(toolchainFile)?.[1];
const env = { ...process.env, CARGO_HTTP_USER_AGENT: UA, CARGO_TERM_COLOR: 'never', GIT_TERMINAL_PROMPT: '0' };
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
  const r = { name: t.name, url: t.url, dir: t.dir ?? '.', commit, pinned: t.commit, times: {}, status: 'ok' };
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
    step('git clean', run('git', ['clean', '-fdq'], { cwd: repoDir, env, log }));
    r.times.clone = (performance.now() - t0) / 1000;
    r.cached = have;
    r.date = run('git', ['show', '-s', '--format=%cI', 'HEAD'], { cwd: repoDir, env, log }).out.trim();
    r.title = run('git', ['show', '-s', '--format=%s', 'HEAD'], { cwd: repoDir, env, log }).out.trim();
    if (reusable) {
      r.reused = true;
    } else {
      // 2. dependencies (the target's own Cargo.lock)
      const locked = t.locked !== false && fs.existsSync(path.join(wsDir, 'Cargo.lock'));
      r.times.fetch = step('cargo fetch', run('cargo', ['fetch', ...(locked ? ['--locked'] : [])], { cwd: wsDir, env, log, timeoutMin: 20 })).secs;
      // 3. index, extract, check
      for (const f of [dataFile, reportFile, stamp]) fs.rmSync(f, { force: true });
      const args = ['build', wsDir, '--out', dataFile, '--report', reportFile, '--name', t.name];
      if (t.config) args.push('--config', path.join(repoDir, t.config));
      const b = step('repo-atlas build', run(bin, args, { cwd: wsDir, env, log, timeoutMin: t.timeoutMinutes ?? 40 }), [0, 1]);
      r.times.build = b.secs;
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
    r.metrics = metricsOf(report, data, checked);
    r.commandIds = data.base.commands.map((c) => c.id).sort();
    const tt = r.times;
    console.log(
      (r.reused ? '(이전 결과를 씀) ' : '') + '받기 ' + secs(tt.clone) + (r.cached ? '(캐시)' : '') + ', 의존성 ' + secs(tt.fetch) + ', 색인 ' + secs(tt.index) + ', 추출 ' + secs(tt.extract) + ', build 전체 ' + secs(tt.build),
    );
  } catch (e) {
    r.status = 'error';
    r.error = String(e.message ?? e);
    console.log('오류');
    console.log('  ' + r.error.replaceAll('\n', '\n  ') + '\n  기록: ' + log);
  }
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
  r.rows = c.rows;
  r.added = c.added;
  r.removed = c.removed;
  const moved = c.rows.filter((x) => x.status === 'moved');
  const changed = c.rows.filter((x) => x.status !== 'same');
  if (!opt.update) r.status = moved.length ? 'moved' : 'ok';
  const shown = opt.all ? c.rows : changed;
  const cellsOf = (x) => (x.commit ? ['커밋', 'commit', x.base, x.now, '-', '0', STATUS.moved] : cells(x));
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
  text.push(...tail, '');
  md.push('', ...tail.map((l) => '- ' + l), '');
  summary.push([r.name, r.commit.slice(0, 12), opt.update ? '기준 고침' : moved.length ? '바뀜' : '통과', String(c.rows.length), String(moved.length)]);
}

const timeHead = ['대상', '받기', '의존성', '색인', '추출', 'build 전체'];
const timeRows = results.map((r) => [r.name, secs(r.times.clone) + (r.cached ? '(캐시)' : ''), secs(r.times.fetch), secs(r.times.index), secs(r.times.extract), secs(r.times.build)]);
const sumHead = ['대상', '커밋', '결과', '항목', '바뀜'];
console.log(text.join('\n'));
console.log(textTable(sumHead, summary, [false, false, false, true, true]));
console.log('\n' + textTable(timeHead, timeRows, [false, true, true, true, true, true]));
md.push('## 요약', '', mdTable(sumHead, summary), '', '## 시간', '', mdTable(timeHead, timeRows), '');

const errors = results.filter((r) => r.status === 'error').length;
const movedCount = results.filter((r) => r.status === 'moved').length;
const exit = errors ? 2 : movedCount ? 1 : 0;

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

const verdict = exit === 2 ? '오류 (종료 2)' : exit === 1 ? '바뀐 수치 있음 (종료 1)' : opt.update ? '기준 고침 (종료 0)' : '기준 안 (종료 0)';
console.log('\n결과: ' + verdict);
md.push('결과: ' + verdict, '');
fs.writeFileSync(path.join(out, 'watch-report.md'), md.join('\n'));
fs.writeFileSync(path.join(out, 'watch-report.json'), JSON.stringify({ schema: 'repo-atlas-watch-report/1', tool, exit, update: opt.update, targets: results }, null, 2) + '\n');
if (process.env.GITHUB_STEP_SUMMARY) fs.appendFileSync(process.env.GITHUB_STEP_SUMMARY, md.join('\n') + '\n');
process.exit(exit);
