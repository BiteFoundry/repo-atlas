#!/usr/bin/env node
// Large real repository run: clones a public Rust repository at a pinned commit outside this repo,
// then times every step (dependency fetch, build, validate, pack, history and append, terminal app,
// web page in headless Chromium, desktop app) with its peak memory, and prints one table.
// With watch/large/<name>-expected.json the entry points are matched against it as watch.mjs does.
// Node built-ins only. Results: <work>/out/<name>/scale-report.{json,md}. See docs/RESULT-rust-10.md
// (10-3) and docs/RESULT-rust-11.md (11-3).
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const UA = 'repo-atlas-build (generic client)';

// commits dated on or before 2026-11-11; history: commits the history step indexes
const TARGETS = {
  uv: {
    url: 'https://github.com/astral-sh/uv.git',
    commit: 'cb44dfa2757fbf52952119c0e4b55d2a3c9be4ec',
    date: '2026-11-10',
    dir: '.',
    history: 3,
  },
  // actix-web REST API, tonic gRPC (generated code is committed in lib/api/src/grpc/), clap tools.
  // Build scripts run prost-build, which needs protoc (PROTOC or PATH); qdrant's CI uses 34.1
  qdrant: {
    url: 'https://github.com/qdrant/qdrant.git',
    commit: '09bb4ca503634d37cd41551eca2e5b5cb44939f7',
    date: '2026-11-11',
    dir: '.',
    history: 3,
    needs: ['protoc'],
  },
};
const STEPS = ['clone', 'fetch', 'build', 'validate', 'pack', 'history', 'jobs', 'index', 'tui', 'web', 'desktop'];
// rust-analyzer settings the index step tries (`rust-analyzer scip --config-path`). scip ignores
// cargo.buildScripts.enable and procMacro.enable (the index comes out byte for byte the same), so
// build scripts are turned off by a command that prints nothing: no OUT_DIR, no proc-macro dylibs.
// --num-threads only sets the threads that fill the caches before the index is written
const INDEX_CONFIGS = {
  default: {},
  'no-test': { config: { cfg: { setTest: false } } },
  'no-build-scripts': { config: { cargo: { buildScripts: { overrideCommand: ['true'] } } } },
  'no-test-no-build-scripts': { config: { cfg: { setTest: false }, cargo: { buildScripts: { overrideCommand: ['true'] } } } },
  'threads-8': { args: ['--num-threads', '8'] },
};

const USAGE = `사용법: node scripts/scale-real.mjs --work <폴더> [옵션]
  --work <폴더>        저장소, 의존성, 결과를 둘 폴더 (이 저장소 밖. 기본 $XDG_CACHE_HOME/repo-atlas-scale)
  --target <이름>      대상 (기본 uv. 대상: ${Object.keys(TARGETS).join(', ')})
  --steps <a,b>        이 단계만 (기본 jobs와 index를 뺀 전부: ${STEPS.join(',')}). 앞 단계의 결과 파일을 씀
  --bin <파일>         repo-atlas 실행 파일 (기본 target/release/repo-atlas)
  --desktop <파일>     데스크톱 앱 (기본 desktop/target/release/repo-atlas-desktop, 없으면 건너뜀)
  --chrome <파일>      Chromium (기본 CHROME 환경 변수, 없으면 ~/.cache/ms-playwright의 headless shell)
  --cargo-home <폴더>  의존성을 받을 CARGO_HOME (기본 <work>/cargo-home, inherit이면 지금 설정)
  --toolchain <이름>   대상을 색인할 툴체인 (기본 rust-toolchain.toml의 channel)
  --jobs <N>           history 단계의 build --jobs (기본 1). jobs 단계는 같은 커밋을 이 값으로 다시 만들고
                       history 단계의 결과와 바이트 단위로 견줌
  --index <a,b>        index 단계에서 돌릴 rust-analyzer 설정 (기본 전부: ${Object.keys(INDEX_CONFIGS).join(', ')})
  --features <a,b>     색인할 cargo feature. build, history, jobs 단계의 repo-atlas build에 넘기고 index 단계의
                       rust-analyzer 설정에 더함. 결과는 <work>/out/<대상>-features-<이름들>에 따로 씀
  --all-features, --no-default-features  위와 같이 넘김
  --runs <N>           웹 화면과 데스크톱을 잴 횟수 (기본 3)
종료 코드: 0 모든 단계가 끝남, 1 실패한 단계 있음, 2 사용법이나 준비 문제`;

function fail(msg) {
  console.error('scale-real: ' + msg);
  process.exit(2);
}

function parseArgs(argv) {
  const o = { target: 'uv', jobs: 1, runs: 3 };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const val = () => argv[++i] ?? fail(a + ' 뒤에 값이 없음');
    switch (a) {
      case '--work': o.work = val(); break;
      case '--target': o.target = val(); break;
      case '--steps': o.steps = val().split(',').filter(Boolean); break;
      case '--bin': o.bin = val(); break;
      case '--desktop': o.desktop = val(); break;
      case '--chrome': o.chrome = val(); break;
      case '--cargo-home': o.cargoHome = val(); break;
      case '--toolchain': o.toolchain = val(); break;
      case '--jobs': o.jobs = Number(val()); break;
      case '--runs': o.runs = Number(val()); break;
      case '--index': o.index = val().split(',').filter(Boolean); break;
      case '--features': o.features = [...(o.features ?? []), ...val().split(/[\s,]+/).filter(Boolean)]; break;
      case '--all-features': o.allFeatures = true; break;
      case '--no-default-features': o.noDefaultFeatures = true; break;
      case '-h': case '--help': console.log(USAGE); process.exit(0);
      default: fail('모르는 인자: ' + a + '\n' + USAGE);
    }
  }
  if (!(o.jobs >= 1) || !(o.runs >= 1)) fail('--jobs와 --runs는 1 이상');
  return o;
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const loadavg = () => fs.readFileSync('/proc/loadavg', 'utf8').split(' ').slice(0, 3).map(Number);

// ---------- one measured command ----------

/** The process and all its descendants. */
function tree(root) {
  const all = [root];
  for (let i = 0; i < all.length; i++) {
    let kids = '';
    try {
      for (const t of fs.readdirSync('/proc/' + all[i] + '/task')) kids += fs.readFileSync('/proc/' + all[i] + '/task/' + t + '/children', 'utf8') + ' ';
    } catch {}
    for (const p of kids.split(/\s+/).filter(Boolean)) all.push(Number(p));
  }
  return all;
}
function rssKb(pid) {
  try {
    return Number(/VmRSS:\s+(\d+)/.exec(fs.readFileSync('/proc/' + pid + '/status', 'utf8'))?.[1] ?? 0);
  } catch {
    return 0;
  }
}
function comm(pid) {
  try {
    return fs.readFileSync('/proc/' + pid + '/comm', 'utf8').trim();
  } catch {
    return '?';
  }
}

const TIME = fs.existsSync('/usr/bin/time') ? '/usr/bin/time' : null;

/** Runs a command, sampling the resident memory of its process tree every 200 ms. Under
 * /usr/bin/time the largest single process is also known for commands too short to sample. */
function measure(cmd, args, { cwd, env, log, timeoutMin = 60 }) {
  fs.appendFileSync(log, '\n$ ' + [cmd, ...args].join(' ') + '   (' + cwd + ')\n');
  const rss = TIME ? path.join(os.tmpdir(), 'scale-real-' + process.pid + '-' + Math.random().toString(36).slice(2) + '.rss') : null;
  return new Promise((resolve) => {
    const load = loadavg()[0];
    const t0 = performance.now();
    const ch = TIME ? spawn(TIME, ['-f', '%M', '-o', rss, cmd, ...args], { cwd, env, stdio: ['ignore', 'pipe', 'pipe'] }) : spawn(cmd, args, { cwd, env, stdio: ['ignore', 'pipe', 'pipe'] });
    let out = '';
    const keep = (d) => {
      out += d;
      if (out.length > 1 << 24) out = out.slice(-(1 << 23));
      fs.appendFileSync(log, d);
    };
    ch.stdout.on('data', keep);
    ch.stderr.on('data', keep);
    let peakTree = 0, peakOne = 0, peakName = '';
    const iv = setInterval(() => {
      let sum = 0;
      for (const p of tree(ch.pid)) {
        const r = rssKb(p);
        sum += r;
        if (r > peakOne) { peakOne = r; peakName = comm(p); }
      }
      peakTree = Math.max(peakTree, sum);
    }, 200);
    const kill = setTimeout(() => {
      for (const p of tree(ch.pid).reverse()) try { process.kill(p, 'SIGKILL'); } catch {}
    }, timeoutMin * 60_000);
    ch.on('error', (e) => { out += String(e); });
    ch.on('close', (code, signal) => {
      clearInterval(iv);
      clearTimeout(kill);
      const secs = (performance.now() - t0) / 1000;
      fs.appendFileSync(log, '[exit ' + (code ?? signal) + ', ' + secs.toFixed(1) + 's]\n');
      if (rss && fs.existsSync(rss)) {
        const kb = Number(fs.readFileSync(rss, 'utf8').trim().split('\n').pop()) || 0;
        fs.rmSync(rss, { force: true });
        if (kb > peakOne) { peakOne = kb; peakName = path.basename(cmd); }
        peakTree = Math.max(peakTree, kb);
      }
      resolve({ code: code ?? signal, secs, peakMB: Math.round(peakTree / 1024), peakOneMB: Math.round(peakOne / 1024), peakName, load, out });
    });
  });
}

// ---------- headless Chromium ----------

function findChrome(o) {
  if (o.chrome) return o.chrome;
  if (process.env.CHROME) return process.env.CHROME;
  const base = path.join(os.homedir(), '.cache/ms-playwright');
  if (!fs.existsSync(base)) return null;
  const dirs = fs.readdirSync(base).filter((d) => d.startsWith('chromium_headless_shell-')).sort().reverse();
  for (const d of dirs) {
    const p = path.join(base, d, 'chrome-headless-shell-linux64/chrome-headless-shell');
    if (fs.existsSync(p)) return p;
  }
  return null;
}

// marks when the command list is there, and two frames after
const INIT = '(() => { const t = () => { if (document.querySelector("#catalog button.cmd")) { window.__catalogAt = performance.now(); requestAnimationFrame(() => requestAnimationFrame(() => { window.__catalogFrames = performance.now(); })); } else requestAnimationFrame(t); }; requestAnimationFrame(t); })()';

// picks the command whose graph map has the most nodes, opens its map, clicks 10 function nodes,
// opens the whole-repository map and clicks 10 nodes there. A click is the time until two frames
// after pointerup
const PROBE = `(async () => {
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  const frames = () => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
  const out = {};
  for (let i = 0; i < 15000 && window.__catalogFrames === undefined; i++) await wait(20);
  out.catalog = Math.round(window.__catalogAt); out.catalogFrames = Math.round(window.__catalogFrames);
  const msg = document.querySelector('#loadmsg'); if (msg && !msg.hidden) out.err = msg.textContent;
  await wait(1500);
  const cmds = [...document.querySelectorAll('#catalog button.cmd')]; out.commands = cmds.length;
  document.querySelector('#vt-graph').click(); await wait(300);
  let best = cmds[0], most = -1;
  for (const b of cmds.slice(0, 40)) {
    b.click(); await wait(250); await frames();
    const n = document.querySelectorAll('#gsvg .gn').length;
    if (n > most) { most = n; best = b; }
  }
  document.querySelector('#vt-tree')?.click(); await wait(300);
  best.click(); await wait(500);
  out.command = best.textContent.trim().slice(0, 60);
  let s = performance.now(); document.querySelector('#vt-graph').click();
  for (let i = 0; i < 3000 && !document.querySelector('#gsvg .gn'); i++) await wait(20);
  await frames(); out.graph = Math.round(performance.now() - s); out.nodes = document.querySelectorAll('#gsvg .gn').length;
  const click = async (g) => { const t = performance.now(); g.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, button: 0 })); g.dispatchEvent(new PointerEvent('pointerup', { bubbles: true })); await frames(); return Math.round(performance.now() - t); };
  const fns = [...document.querySelectorAll('#gsvg .gn:not(.moren):not(.craten):not(.grpn):not(.cmdn)')];
  out.clicks = []; for (const g of fns.slice(5, 15)) { out.clicks.push(await click(g)); await wait(400); }
  s = performance.now(); document.querySelector('#gs-all').click();
  for (let i = 0; i < 3000 && !document.querySelector('#gsvg .craten, #gsvg .gn'); i++) await wait(20);
  await frames(); out.all = Math.round(performance.now() - s); out.allNodes = document.querySelectorAll('#gsvg .gn').length;
  out.allClicks = []; for (const g of [...document.querySelectorAll('#gsvg .gn')].slice(0, 10)) { out.allClicks.push(await click(g)); await wait(400); }
  return out;
})()`;

async function chromeProbe(chrome, url, timeoutMs = 600_000) {
  const port = 9500 + Math.floor(Math.random() * 400);
  const profile = fs.mkdtempSync(path.join(os.tmpdir(), 'scale-real-chrome-'));
  const args = ['--remote-debugging-port=' + port, '--user-data-dir=' + profile, '--no-sandbox', '--hide-scrollbars', '--window-size=1440,900', '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1', 'about:blank'];
  if (!/headless-shell/.test(chrome)) args.unshift('--headless=new');
  const ch = spawn(chrome, args, { stdio: 'ignore' });
  const logs = [];
  let ws;
  try {
    for (let i = 0; i < 100 && !ws; i++) {
      try {
        const list = await (await fetch('http://127.0.0.1:' + port + '/json')).json();
        const pg = list.find((t) => t.type === 'page');
        if (pg) ws = new WebSocket(pg.webSocketDebuggerUrl);
      } catch {}
      if (!ws) await sleep(100);
    }
    if (!ws) throw new Error('Chromium에 붙지 못함');
    await new Promise((r, j) => { ws.onopen = r; ws.onerror = () => j(new Error('CDP 연결 실패')); });
    let id = 0;
    const pending = new Map();
    let loaded = () => {};
    ws.onmessage = (m) => {
      const d = JSON.parse(m.data);
      if (d.id && pending.has(d.id)) { pending.get(d.id)(d); pending.delete(d.id); }
      if (d.method === 'Page.loadEventFired') loaded();
      if (d.method === 'Runtime.exceptionThrown') logs.push('exception ' + (d.params.exceptionDetails.exception?.description ?? d.params.exceptionDetails.text));
      if (d.method === 'Runtime.consoleAPICalled' && d.params.type === 'error') logs.push('error ' + d.params.args.map((a) => a.value ?? a.description).join(' '));
    };
    const send = (method, params = {}) => new Promise((r) => { const i = ++id; pending.set(i, r); ws.send(JSON.stringify({ id: i, method, params })); });
    await send('Runtime.enable');
    await send('Page.enable');
    await send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
    await send('Page.addScriptToEvaluateOnNewDocument', { source: INIT });
    const load = new Promise((r) => { loaded = r; });
    await send('Page.navigate', { url });
    await Promise.race([load, sleep(120_000)]);
    const timeout = sleep(timeoutMs).then(() => ({ result: { exceptionDetails: { text: '시간 초과' } } }));
    const r = await Promise.race([send('Runtime.evaluate', { expression: PROBE, returnByValue: true, awaitPromise: true }), timeout]);
    const ex = r.result?.exceptionDetails;
    return { ...(r.result?.result?.value ?? {}), ...(ex ? { exception: ex.exception?.description ?? ex.text } : {}), logs };
  } finally {
    try { ws?.close(); } catch {}
    ch.kill('SIGKILL');
    await sleep(300);
    fs.rmSync(profile, { recursive: true, force: true });
  }
}

// ---------- desktop app ----------

// in each page: waits for the command list (and two frames), marks it and ends the app. A page
// without it (the one shown while packing) gives nothing, so the app goes on to the next page
const DESKTOP_PROBE = '(async () => { for (let i = 0; i < 6000 && !document.querySelector("#catalog button.cmd"); i++) await new Promise(r => setTimeout(r, 20)); if (!document.querySelector("#catalog button.cmd")) return undefined; await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))); await window.__atlasMark("catalog"); return { commands: document.querySelectorAll("#catalog button.cmd").length }; })()';

async function desktopOpen(bin, file, dir, cache, log) {
  const probe = path.join(dir, 'desktop-probe.js');
  fs.writeFileSync(probe, DESKTOP_PROBE);
  const outFile = path.join(dir, 'desktop-probe-out.json');
  fs.rmSync(outFile, { force: true });
  const env = { ...process.env, NO_AT_BRIDGE: '1', REPO_ATLAS_PROBE: probe, REPO_ATLAS_PROBE_OUT: outFile, XDG_CACHE_HOME: cache, XDG_CONFIG_HOME: path.join(cache, 'config') };
  const r = await measure('xvfb-run', ['-a', '-s', '-screen 0 1920x1200x24', 'dbus-run-session', '--', bin, file], { cwd: dir, env, log, timeoutMin: 10 });
  const res = fs.existsSync(outFile) ? JSON.parse(fs.readFileSync(outFile, 'utf8')) : null;
  return { secs: +r.secs.toFixed(1), peakMB: r.peakMB, load: r.load, code: r.code, catalog: res?.marks?.catalog ?? null, marks: res?.marks ?? null };
}

// ---------- helpers ----------

function countRust(dir) {
  let files = 0, lines = 0, longest = 0;
  const walk = (d) => {
    for (const e of fs.readdirSync(d, { withFileTypes: true })) {
      if (e.name === '.git' || e.name === 'target') continue;
      const p = path.join(d, e.name);
      if (e.isDirectory()) walk(p);
      else if (e.isFile() && e.name.endsWith('.rs')) {
        const text = fs.readFileSync(p, 'utf8');
        const n = text.split('\n').length - (text.endsWith('\n') ? 1 : 0);
        files++;
        lines += n;
        longest = Math.max(longest, n);
      }
    }
  };
  walk(dir);
  return { files, lines, longest };
}

const mb = (bytes) => (bytes / 1e6).toFixed(1) + 'MB';
const size = (f) => (fs.existsSync(f) ? fs.statSync(f).size : null);
const median = (v) => { const s = [...v].sort((a, b) => a - b); return s.length ? s[Math.floor(s.length / 2)] : null; };
const range = (v) => (v.length ? Math.min(...v) + '~' + Math.max(...v) : '-');

function dataNumbers(file) {
  const d = JSON.parse(fs.readFileSync(file, 'utf8'));
  const edges = {};
  const out = {};
  for (const e of d.base.edges) {
    edges[e.kind ?? 'call'] = (edges[e.kind ?? 'call'] ?? 0) + 1;
    out[e.from] = (out[e.from] ?? 0) + 1;
  }
  let code = 0, longest = 0;
  for (const f of d.base.functions) {
    code += (f.code ?? '').length;
    longest = Math.max(longest, (f.code ?? '').split('\n').length);
  }
  return {
    functions: d.base.functions.length,
    edges,
    edgesTotal: d.base.edges.length,
    commands: d.base.commands.length,
    tests: (d.tests ?? []).length,
    crates: d.crates.length,
    files: new Set(d.base.functions.map((f) => f.file)).size,
    commits: (d.commits ?? []).length,
    codeMB: +(code / 1e6).toFixed(1),
    longestFunctionLines: longest,
    maxOutEdges: Math.max(0, ...Object.values(out)),
  };
}

// ---------- main ----------

const opt = parseArgs(process.argv.slice(2));
const target = TARGETS[opt.target] ?? fail('모르는 대상: ' + opt.target);
// jobs and index index the target several more times: only when asked for
const steps = opt.steps ?? STEPS.filter((s) => s !== 'jobs' && s !== 'index');
for (const s of steps) if (!STEPS.includes(s)) fail('모르는 단계: ' + s);
const cache = process.env.XDG_CACHE_HOME || path.join(os.homedir(), '.cache');
const work = path.resolve(opt.work ?? path.join(cache, 'repo-atlas-scale'));
fs.mkdirSync(work, { recursive: true });
const rel = path.relative(fs.realpathSync(ROOT), fs.realpathSync(work));
if (rel === '' || (!rel.startsWith('..') && !path.isAbsolute(rel))) fail('--work 폴더가 이 저장소 안에 있음: ' + work + '. 대상 저장소의 코드가 커밋되지 않게 저장소 밖을 쓸 것');
const bin = path.resolve(opt.bin ?? path.join(ROOT, 'target/release/repo-atlas'));
if (!fs.existsSync(bin)) fail('repo-atlas 실행 파일이 없음: ' + bin + ' (cargo build --release -p atlas-cli)');
const repo = path.join(work, 'repos', opt.target);
const wsDir = path.join(repo, target.dir);
// the cargo feature options, as repo-atlas build takes them; another setting writes another folder
const features = [...new Set(opt.features ?? [])].sort();
const featArgs = [...(opt.allFeatures ? ['--all-features'] : []), ...(opt.noDefaultFeatures ? ['--no-default-features'] : []), ...(features.length ? ['--features', features.join(',')] : [])];
const featName = [...(opt.allFeatures ? ['all'] : []), ...(opt.noDefaultFeatures ? ['no-default'] : []), ...features].join('-').replace(/[^\w.-]+/g, '_');
const out = path.join(work, 'out', opt.target + (featName ? '-features-' + featName : ''));
fs.mkdirSync(out, { recursive: true });
const log = path.join(out, 'scale.log');
const toolchain = opt.toolchain ?? /channel\s*=\s*"([^"]+)"/.exec(fs.readFileSync(path.join(ROOT, 'rust-toolchain.toml'), 'utf8'))?.[1];
const env = { ...process.env, CARGO_HTTP_USER_AGENT: UA, GIT_HTTP_USER_AGENT: UA, CARGO_TERM_COLOR: 'never', GIT_TERMINAL_PROMPT: '0' };
if (toolchain) env.RUSTUP_TOOLCHAIN = toolchain;
if (opt.cargoHome !== 'inherit') env.CARGO_HOME = path.resolve(opt.cargoHome ?? path.join(work, 'cargo-home'));

const reportFile = path.join(out, 'scale-report.json');
const report = fs.existsSync(reportFile) ? JSON.parse(fs.readFileSync(reportFile, 'utf8')) : { steps: {} };
Object.assign(report, { target: opt.target, url: target.url, commit: target.commit, date: target.date, features: featArgs.join(' '), host: { cpus: os.cpus().length, memGB: Math.round(os.totalmem() / 2 ** 30) } });
const save = () => fs.writeFileSync(reportFile, JSON.stringify(report, null, 1) + '\n');
let failed = 0;
function record(name, r, extra = {}) {
  report.steps[name] = { secs: +r.secs.toFixed(1), peakMB: r.peakMB, peakOneMB: r.peakOneMB, peakName: r.peakName, load: r.load, code: r.code, ...extra };
  if (r.code !== 0) {
    failed++;
    console.error(name + ' 실패 (종료 ' + r.code + ')\n' + r.out.trim().split('\n').slice(-15).join('\n'));
  }
  console.error(name + ': ' + r.secs.toFixed(1) + '초, 최대 ' + r.peakMB + 'MB (부하 ' + r.load + ')');
  save();
  return r.code === 0;
}
const git = (args, cwd = repo) => spawnSync('git', args, { cwd, env, encoding: 'utf8' });
const index = (text) => {
  const m = /색인 ([\d.]+)초, 추출 ([\d.]+)초/.exec(text);
  return m ? { index: +m[1], extract: +m[2] } : {};
};
const data = path.join(out, 'data.json');
const hist = path.join(out, 'history.json');
const histFull = path.join(out, 'history-append.json');
const page = path.join(out, 'page.html');
const histPage = path.join(out, 'history.html');

if (steps.includes('clone')) {
  const head = () => (fs.existsSync(path.join(repo, '.git')) ? git(['rev-parse', 'HEAD']).stdout.trim() : '');
  if (head() !== target.commit) {
    fs.rmSync(repo, { recursive: true, force: true });
    fs.mkdirSync(repo, { recursive: true });
    git(['init', '-q']);
    git(['remote', 'add', 'origin', target.url]);
    // the pinned commit and enough first-parent history for the history step
    const r = await measure('git', ['fetch', '-q', '--depth', String(target.history + 5), 'origin', target.commit], { cwd: repo, env, log });
    if (record('clone', r)) git(['checkout', '-q', '--detach', 'FETCH_HEAD']);
  }
  if (head() !== target.commit) fail('저장소가 ' + target.commit + '에 있지 않음: ' + repo);
}
if (!fs.existsSync(wsDir)) fail('저장소가 없음: ' + wsDir + ' (clone 단계를 먼저)');
// tools the target's build scripts run. Without them rust-analyzer still indexes, but the build
// scripts fail and code they generate is missing
for (const t of target.needs ?? []) {
  const envName = t.toUpperCase();
  if (env[envName] ? !fs.existsSync(env[envName]) : spawnSync('sh', ['-c', 'command -v ' + t]).status !== 0) fail(t + '가 없음: ' + envName + ' 환경 변수나 PATH로 줄 것 (대상의 빌드 스크립트가 씀)');
}
report.rust = countRust(repo);
save();

if (steps.includes('fetch')) record('fetch', await measure('cargo', ['fetch', '--locked'], { cwd: wsDir, env, log }));

if (steps.includes('build')) {
  const r = await measure(bin, ['build', '--overwrite', wsDir, '--out', data, '--report', path.join(out, 'report.json'), '--name', opt.target, ...featArgs], { cwd: out, env, log, timeoutMin: 120 });
  record('build', r, index(r.out));
  if (fs.existsSync(data)) report.data = dataNumbers(data);
  save();
}

async function validateAndPack(name, input, html) {
  if (!fs.existsSync(input)) return;
  const v = await measure(bin, ['validate', input, '--format', 'json'], { cwd: out, env, log });
  let errors = null, warnings = null;
  try {
    const j = JSON.parse(v.out.slice(v.out.indexOf('{')));
    errors = j.errors.length;
    warnings = j.warnings.length;
  } catch {}
  record('validate' + name, v, { errors, warnings });
  const p = await measure(bin, ['pack', '--overwrite', input, '--out', html], { cwd: out, env, log });
  record('pack' + name, p, { dataBytes: size(input), htmlBytes: size(html) });
}
if (steps.includes('validate') || steps.includes('pack')) {
  await validateAndPack('', data, page);
  // history data from an earlier run
  if (!steps.includes('history')) await validateAndPack(' (history)', histFull, histPage);
}

if (steps.includes('history')) {
  const h = target.history;
  const jobs = ['--jobs', String(opt.jobs), ...featArgs];
  const r = await measure(bin, ['build', '--overwrite', wsDir, '--commits', 'HEAD~' + h + '..HEAD~1', '--out', hist, '--name', opt.target, ...jobs], { cwd: out, env, log, timeoutMin: 240 });
  record('history', r, { snapshots: h, jobs: opt.jobs, ...index(r.out) });
  const a = await measure(bin, ['build', '--overwrite', wsDir, '--append', hist, '--out', histFull, '--name', opt.target, ...jobs], { cwd: out, env, log, timeoutMin: 120 });
  record('append', a, index(a.out));
  await validateAndPack(' (history)', histFull, histPage);
}

if (steps.includes('jobs')) {
  // the same commits as the history step, with --jobs N: time, memory, and the same bytes
  if (!fs.existsSync(hist)) fail('history 단계의 결과가 없음: ' + hist);
  const h = target.history;
  const out2 = path.join(out, 'history-j' + opt.jobs + '.json');
  const r = await measure(bin, ['build', '--overwrite', wsDir, '--commits', 'HEAD~' + h + '..HEAD~1', '--out', out2, '--name', opt.target, '--jobs', String(opt.jobs), ...featArgs], { cwd: out, env, log, timeoutMin: 240 });
  const same = fs.existsSync(out2) && Buffer.compare(fs.readFileSync(out2), fs.readFileSync(hist)) === 0;
  record('jobs ' + opt.jobs, r, { snapshots: h, jobs: opt.jobs, sameAsJobs1: same, ...index(r.out) });
}

if (steps.includes('index')) {
  // rust-analyzer settings that may index faster, and what each does to the data
  const names = opt.index ?? Object.keys(INDEX_CONFIGS);
  const edgeSet = (file) => new Set(JSON.parse(fs.readFileSync(file, 'utf8')).base.edges.map((e) => e.from + ' ' + e.to + ' ' + (e.kind ?? 'call')));
  let base = null;
  for (const name of names) {
    if (!(name in INDEX_CONFIGS)) fail('모르는 설정: ' + name);
    const scip = path.join(out, 'index-' + name + '.scip');
    const args = ['scip', '.', '--output', scip, ...(INDEX_CONFIGS[name].args ?? [])];
    // the feature options as repo-atlas build gives them to rust-analyzer
    const config = structuredClone(INDEX_CONFIGS[name].config ?? {});
    if (featArgs.length) config.cargo = { ...config.cargo, features: opt.allFeatures ? 'all' : features, noDefaultFeatures: !!opt.noDefaultFeatures };
    if (Object.keys(config).length) {
      const cfg = path.join(out, 'index-' + name + '.json');
      fs.writeFileSync(cfg, JSON.stringify(config) + '\n');
      args.push('--config-path', cfg);
    }
    const r = await measure('rust-analyzer', args, { cwd: wsDir, env, log, timeoutMin: 120 });
    const d = path.join(out, 'data-index-' + name + '.json');
    const x = await measure(bin, ['build', '--overwrite', wsDir, '--scip', scip, '--out', d, '--report', path.join(out, 'data-index-' + name + '.report.json'), '--name', opt.target, ...featArgs], { cwd: out, env, log });
    const extra = { scipBytes: size(scip), extractSecs: +x.secs.toFixed(1) };
    if (fs.existsSync(d)) {
      extra.data = dataNumbers(d);
      if (name === 'default') base = edgeSet(d);
      else if (base) {
        const e = edgeSet(d);
        extra.edgesOnlyDefault = [...base].filter((k) => !e.has(k)).length;
        extra.edgesOnlyThis = [...e].filter((k) => !base.has(k)).length;
      }
    }
    record('index ' + name, r, extra);
    fs.rmSync(scip, { force: true });
  }
}

if (steps.includes('tui') && fs.existsSync(histFull)) {
  const b = spawnSync('cargo', ['build', '--release', '-p', 'atlas-tui', '--example', 'timing'], { cwd: ROOT, env: { ...process.env, CARGO_HTTP_USER_AGENT: UA }, encoding: 'utf8' });
  if (b.status !== 0) fail('atlas-tui timing 빌드 실패\n' + b.stderr.slice(-2000));
  const r = await measure(path.join(ROOT, 'target/release/examples/timing'), [histFull, '200', '50'], { cwd: out, env: { ...env, ROUNDS: '3' }, log, timeoutMin: 15 });
  const num = (re) => { const m = re.exec(r.out); return m ? Number(m[1]) : null; };
  record('tui', r, {
    open: num(/total (\d+) ms\n/),
    keyMedian: num(/all keys: \d+ , median ([\d.]+) ms/),
    keyMax: num(/all keys: \d+ , median [\d.]+ ms, max ([\d.]+) ms/),
    changeShownMax: num(/comparison changes: \d+, shown after max (\d+) ms/),
    bracketMedian: num(/median: \[ (\d+) ms/),
  });
}

if (steps.includes('web')) {
  const chrome = findChrome(opt);
  if (!chrome) fail('Chromium이 없음 (--chrome 또는 CHROME)');
  for (const [name, html] of [['web', page], ['web (history)', histPage]]) {
    if (!fs.existsSync(html)) continue;
    const runs = [];
    for (let i = 0; i < opt.runs; i++) runs.push({ load: loadavg()[0], ...(await chromeProbe(chrome, 'file://' + html)) });
    const ok = runs.every((r) => r.catalog > 0 && !r.exception && !r.err);
    report.steps[name] = { code: ok ? 0 : 1, runs };
    if (!ok) failed++;
    save();
    console.error(name + ': 커맨드 목록 ' + runs.map((r) => r.catalog).join(', ') + 'ms');
  }
}

if (steps.includes('desktop')) {
  const desk = path.resolve(opt.desktop ?? path.join(ROOT, 'desktop/target/release/repo-atlas-desktop'));
  const tools = spawnSync('sh', ['-c', 'command -v xvfb-run && command -v dbus-run-session']).status === 0;
  if (!fs.existsSync(desk) || !tools) {
    report.steps.desktop = { skipped: !fs.existsSync(desk) ? '실행 파일 없음: ' + desk : 'xvfb-run이나 dbus-run-session 없음' };
    console.error('desktop: 건너뜀 (' + report.steps.desktop.skipped + ')');
  } else if (fs.existsSync(histFull) && fs.existsSync(histPage)) {
    // a cache folder of its own. WebKitGTK and Mesa fill theirs (shaders, the GStreamer registry)
    // the first time, about 3 s on this VM: one open before the runs, not counted
    const cacheDir = path.join(out, 'desktop-cache');
    const pages = path.join(cacheDir, 'dev.repo-atlas.desktop/pages');
    await desktopOpen(desk, histPage, out, cacheDir, log);
    const runs = [];
    for (let i = 0; i < opt.runs; i++) {
      // without the app's page cache the first open reads, checks and packs the JSON; the second uses the cache
      fs.rmSync(pages, { recursive: true, force: true });
      const first = await desktopOpen(desk, histFull, out, cacheDir, log);
      const again = await desktopOpen(desk, histFull, out, cacheDir, log);
      const html = await desktopOpen(desk, histPage, out, cacheDir, log);
      runs.push({ jsonFirst: first, jsonCached: again, html });
    }
    const ok = runs.every((r) => r.jsonFirst.catalog && r.jsonCached.catalog && r.html.catalog);
    report.steps.desktop = { code: ok ? 0 : 1, runs };
    if (!ok) failed++;
    save();
  }
}

// ---------- entry points ----------

// The entries for data indexed with the data's cargo features (`index`): a case of
// `featureCases` counts when the data has all its features (or allFeatures), and its entries take
// the place of the ones it names in `replaces` (an entry's id or inline line). Without
// featureCases, or for data with the default features, `entries` as they are (docs/BUILD-GUIDE.md 7.5)
function entriesFor(expected, d) {
  const idx = d.index ?? {};
  const on = new Set(idx.features ?? []);
  const cases = (expected.featureCases ?? []).filter((c) => idx.allFeatures || c.features.every((f) => on.has(f)));
  const replaced = new Set(cases.flatMap((c) => c.replaces ?? []));
  const entries = expected.entries.filter((e) => !replaced.has(e.inline ?? e.id)).concat(cases.flatMap((c) => c.entries ?? []));
  return { entries, cases: cases.map((c) => c.features.join(',')) };
}
// the same matching as checkEntries in watch.mjs (docs/BUILD-GUIDE.md 7.5), on entriesFor
function checkEntries(expected, d, rep) {
  const cmds = new Map(d.base.commands.map((c) => [c.id, c]));
  const inline = rep.adapters?.inlineHandlers ?? [];
  const { entries, cases } = entriesFor(expected, d);
  const r = { expected: entries.length, found: 0, missing: [], handler: [], extra: [], outOfScope: (expected.outOfScope ?? []).length, featureCases: cases };
  const ids = new Set();
  const lines = new Set();
  for (const e of entries) {
    if (e.inline !== undefined) {
      lines.add(e.inline);
      if (inline.includes(e.inline)) r.found++;
      else r.missing.push(e.inline + ' (인라인)');
      continue;
    }
    ids.add(e.id);
    const c = cmds.get(e.id);
    if (!c) r.missing.push(e.id + (e.handler ? ' → ' + e.handler : ''));
    else if (e.handler && c.root !== e.handler) r.handler.push(e.id + ': 정답 ' + e.handler + ', 지금 ' + c.root);
    else r.found++;
  }
  for (const c of d.base.commands) if (!ids.has(c.id)) r.extra.push(c.id + ' → ' + c.root);
  for (const l of inline) if (!lines.has(l)) r.extra.push(l + ' (인라인)');
  return r;
}
// the hand-written list in watch/large, against the data and report of the build step
const expectedFile = path.join(ROOT, 'watch/large', opt.target + '-expected.json');
const reportJson = path.join(out, 'report.json');
if (fs.existsSync(expectedFile) && fs.existsSync(data) && fs.existsSync(reportJson)) {
  const expected = JSON.parse(fs.readFileSync(expectedFile, 'utf8'));
  if (expected.commit !== target.commit) console.error('진입점: ' + expectedFile + '의 커밋이 대상과 달라 맞추지 않음');
  else report.entries = checkEntries(expected, JSON.parse(fs.readFileSync(data, 'utf8')), JSON.parse(fs.readFileSync(reportJson, 'utf8')));
}

// ---------- table ----------

if (fs.existsSync(data)) report.data = dataNumbers(data);
if (fs.existsSync(histFull)) report.history = dataNumbers(histFull);
save();

const S = report.steps;
const row = (name, key, note = '') => {
  const s = S[key];
  if (!s || s.secs === undefined) return null;
  return [name, s.secs.toFixed(1) + '초', (s.peakMB / 1024).toFixed(2) + 'GB', s.peakName ?? '', String(s.load), s.code === 0 ? note : '실패 (종료 ' + s.code + ')'];
};
const packNote = (s) => (s ? '데이터 ' + mb(s.dataBytes) + ', HTML ' + mb(s.htmlBytes) : '');
const rows = [
  row('저장소 받기 (git fetch --depth)', 'clone'),
  row('의존성 받기 (cargo fetch)', 'fetch'),
  row('build', 'build', S.build?.index !== undefined ? '색인 ' + S.build.index + '초, 추출 ' + S.build.extract + '초' : ''),
  row('validate', 'validate', S.validate ? '오류 ' + S.validate.errors + ', 경고 ' + S.validate.warnings : ''),
  row('pack', 'pack', packNote(S.pack)),
  row('build --commits (스냅샷 ' + (S.history?.snapshots ?? '') + ', --jobs ' + (S.history?.jobs ?? '') + ')', 'history', S.history?.index !== undefined ? '색인 합 ' + S.history.index + '초' : ''),
  row('build --append (커밋 1)', 'append', S.append?.index !== undefined ? '색인 ' + S.append.index + '초' : ''),
  row('validate (히스토리)', 'validate (history)'),
  row('pack (히스토리)', 'pack (history)', packNote(S['pack (history)'])),
  ...Object.keys(S).filter((k) => k.startsWith('jobs ')).map((k) => row('build --commits --' + k + ' (스냅샷 ' + S[k].snapshots + ')', k, (S[k].index !== undefined ? '색인 합 ' + S[k].index + '초, ' : '') + (S[k].sameAsJobs1 ? '--jobs 1과 같은 바이트' : '--jobs 1과 다름'))),
  ...Object.keys(S).filter((k) => k.startsWith('index ')).map((k) => {
    const s = S[k];
    const n = s.data ? '함수 ' + s.data.functions + ', 엣지 ' + s.data.edgesTotal + ', 커맨드 ' + s.data.commands + ', 테스트 ' + s.data.tests : '';
    const diff = s.edgesOnlyDefault !== undefined ? ', 기본에만 있는 엣지 ' + s.edgesOnlyDefault + ', 이것에만 ' + s.edgesOnlyThis : '';
    return row('rust-analyzer scip (' + k.slice(6) + ')', k, 'SCIP ' + mb(s.scipBytes ?? 0) + ', ' + n + diff);
  }),
  row('터미널 timing example', 'tui', S.tui ? '열기 ' + S.tui.open + 'ms, 키 가운데 ' + S.tui.keyMedian + 'ms, [ 가운데 ' + S.tui.bracketMedian + 'ms' : ''),
].filter(Boolean);
const head = ['단계', '시간', '최대 메모리', '가장 큰 프로세스', '부하', '비고'];
const md = ['| ' + head.join(' | ') + ' |', '|' + head.map(() => '---').join('|') + '|', ...rows.map((r) => '| ' + r.join(' | ') + ' |')];
for (const k of ['web', 'web (history)']) {
  const w = S[k];
  if (!w?.runs) continue;
  const v = (f) => w.runs.map(f).filter((x) => x !== undefined && x !== null);
  const clicks = w.runs.flatMap((r) => r.clicks ?? []);
  md.push('', k + ' (' + w.runs.length + '번, 부하 ' + range(v((r) => r.load)) + '): 커맨드 목록 ' + range(v((r) => r.catalog)) + 'ms, 지도 ' + range(v((r) => r.graph)) + 'ms (노드 ' + range(v((r) => r.nodes)) + '), 클릭 ' + range(clicks) + 'ms (가운데 ' + median(clicks) + '), 전체 지도 ' + range(v((r) => r.all)) + 'ms, 전체 지도 클릭 ' + range(w.runs.flatMap((r) => r.allClicks ?? [])) + 'ms, 콘솔 오류 ' + w.runs.reduce((s, r) => s + (r.logs?.length ?? 0), 0));
}
if (S.desktop?.runs) {
  const v = (k) => range(S.desktop.runs.map((r) => r[k].catalog).filter(Boolean));
  md.push('', '데스크톱 (' + S.desktop.runs.length + '번, 프로세스 시작부터 커맨드 목록): JSON 처음 ' + v('jsonFirst') + 'ms, JSON 캐시 ' + v('jsonCached') + 'ms, pack HTML ' + v('html') + 'ms');
} else if (S.desktop?.skipped) md.push('', '데스크톱: 건너뜀 (' + S.desktop.skipped + ')');
const rs = report.rust ?? {};
const d = report.data ?? {};
md.unshift(
  '== ' + opt.target + ' ' + target.commit.slice(0, 12) + ' (' + target.date + ')' + (featArgs.length ? ' ' + featArgs.join(' ') : '') + ', Rust 파일 ' + rs.files + ', ' + rs.lines + '줄 (가장 긴 파일 ' + rs.longest + '줄)',
  '함수 ' + d.functions + ', 엣지 ' + d.edgesTotal + ' (' + Object.entries(d.edges ?? {}).map(([k, n]) => k + ' ' + n).join(', ') + '), 커맨드 ' + d.commands + ', 테스트 ' + d.tests + ', crate ' + d.crates + ', 함수가 있는 파일 ' + d.files + ', 코드 ' + d.codeMB + 'MB, 가장 긴 함수 ' + d.longestFunctionLines + '줄, 한 함수의 가장 많은 엣지 ' + d.maxOutEdges,
  ...(report.history ? ['히스토리 데이터: 커밋 ' + report.history.commits + ', 기준 스냅샷(가장 오래된 커밋)의 함수 ' + report.history.functions + ', 엣지 ' + report.history.edgesTotal] : []),
  '',
);
const en = report.entries;
if (en) {
  md.push('', '진입점 (watch/large/' + opt.target + '-expected.json' + (en.featureCases?.length ? ', feature 경우 ' + en.featureCases.join(' / ') : '') + '): 정답 ' + en.expected + ' 중 찾음 ' + en.found + ', 놓침 ' + en.missing.length + ', 핸들러 다름 ' + en.handler.length + ', 더 찾음 ' + en.extra.length + ', 범위 밖 ' + en.outOfScope);
  for (const [k, list] of [['놓침', en.missing], ['핸들러 다름', en.handler], ['더 찾음', en.extra]]) for (const x of list) md.push('- ' + k + ': ' + x);
}
const text = md.join('\n') + '\n';
fs.writeFileSync(path.join(out, 'scale-report.md'), text);
console.log(text);
process.exit(failed ? 1 : 0);
