// Repo Atlas viewer. The page holds no repository data of its own: repo-atlas pack puts it into the
// atlas-data element (packed, see atlas_model::packed; the code bodies apart in atlas-code, in
// chunks unpacked when a body in them is shown) and the engine into atlas-wasm. Served over http with
// no embedded data, the page reads atlas-data.json next to it instead (or ?data=<url>), and the
// engine from dist/.
import { createEffect, createRoot, For } from 'solid-js';
import { render } from 'solid-js/web';
import type { Helper, Snap, Source } from '../engine';
import {
  ENG, ctx, setCtx, diff, diffOn, setDiffOn, hb, setHb, hh, setHh, inspected, setFilter, resultsOpen, setResultsOpen, setGEmph, view, snap,
} from './store';
import { Catalog, Head, ImpactView, Inspector, Results, Timeline, catalogTop } from './panels';
import { cFamily, esc } from './text';
import { isEn, lang, toggleLang, tr } from './i18n';
import { bindTree, markSelected, renderTree } from './tree';
import { bindGraph, applyHighlight, clearCachedLayouts, fit, focusSel, renderGraph, zoomCenter } from './graph';
import {
  chooseBase, chooseDepth, chooseHead, graphPick, inspect, loadFirst, reveal, runSearch, selectCmd, setView, toggleDiff,
} from './actions';
import { refreshChartI18n, startChart } from './chart';

const $ = <T extends HTMLElement = HTMLElement>(s: string): T => document.querySelector(s) as T;

// The WebAssembly engine: packed into the atlas-wasm element (engine.ts starts reading it before
// the data is read), or read from dist/ when served over http.
async function loadEngine(): Promise<void> {
  if (ENG.packedEngine) return ENG.packedEngine;
  let bytes: ArrayBuffer;
  if (/^https?:$/.test(location.protocol)) { const r = await fetch('dist/atlas.wasm'); if (!r.ok) throw new Error('dist/atlas.wasm을 읽지 못했습니다 (HTTP ' + r.status + '). scripts/build-viewer.sh로 만드세요.'); bytes = await r.arrayBuffer(); }
  else throw new Error('이 파일에는 계산 엔진이 없습니다. viewer/template.html은 그대로 열지 말고 repo-atlas pack으로 만드세요.');
  await ENG.init(bytes);
}
async function loadAtlasData(): Promise<Source> {
  const el = document.getElementById('atlas-data'), raw = el ? (el.textContent || '').trim() : '';
  if (el && el.dataset.encoding === 'packed+gzip+base64') {
    const code = document.getElementById('atlas-code');
    if (!code) throw new Error('이 파일에는 코드 본문(atlas-code)이 없습니다. repo-atlas pack으로 다시 만드세요.');
    // the engine unpacks the structure itself (DecompressionStream is slow in WebKit)
    const packed = ENG.base64Bytes(raw);
    let parts: string[] | null = null;
    return { packed, gzip: true, code: k => ENG.base64Bytes((parts || (parts = (code.textContent || '').trim().split('.')))[k]) };
  }
  if (raw && raw !== '__ATLAS_DATA__') return { json: raw };
  if (/^https?:$/.test(location.protocol)) {
    const url = new URLSearchParams(location.search).get('data') || 'atlas-data.json';
    const r = await fetch(url);
    if (!r.ok) throw new Error(url + '을 읽지 못했습니다 (HTTP ' + r.status + ').');
    return { json: await r.text() };
  }
  throw new Error('이 파일에는 지도 데이터가 없습니다. viewer/template.html은 그대로 열지 말고 repo-atlas pack으로 데이터를 넣어 만드세요.');
}
function showLoadError(err: unknown): void {
  const m = $('#loadmsg');
  m.textContent = '지도를 열지 못했습니다. ' + (err instanceof Error ? err.message : String(err));
  m.hidden = false;
  console.error(err);
}

/** The shown snapshot's search index, built a thousand functions at a time while the page is idle
 * (after the first frame), until it is complete or another snapshot is shown. A search before that
 * finishes it at once. */
function indexWhileIdle(s: Snap): void {
  const idle = (f: (d?: IdleDeadline) => void) => { if (typeof requestIdleCallback === 'function') requestIdleCallback(f); else setTimeout(f, 100); };
  const step = (d?: IdleDeadline) => {
    if (snap() !== s) return;
    do { if (ENG.prepareSearch(s, 1000)) return; } while (d && d.timeRemaining() > 15);
    idle(step);
  };
  requestAnimationFrame(() => idle(step));
}

function selectCommits(P: URLSearchParams | null): void {
  const { COMMITS } = ctx();
  setHh(COMMITS.length - 1); setHb(Math.max(0, COMMITS.length - 2)); setDiffOn(COMMITS.length > 1);
  if (P) {
    const at = (sha: string | null) => {
      if (!sha) return -1;
      const first = COMMITS.findIndex(c => c.sha.startsWith(sha));
      return first >= 0 && COMMITS.some((c, i) => i > first && c.sha.startsWith(sha)) ? -1 : first;
    };
    const h = at(P.get('h')), b = at(P.get('b'));
    if (h >= 0 && b >= 0 && b < h) { setHb(b); setHh(h); setDiffOn(true); }
    else if (h >= 0 && P.get('b') === null) { setHh(h); setDiffOn(false); }
  }
}

function updateHeaderText(en: boolean): void {
  const ui = ctx().DATA.ui || {};
  $<HTMLInputElement>('#q').placeholder = en ? 'Search symbols, paths, or behavior' : (ui.searchPlaceholder || '심볼·경로·동작으로 코드 검색');
  $('#sform button').textContent = en ? 'Find' : '찾기';
  $('.spop-h').textContent = en ? 'Sample queries' : '추천 질의';
  $('#hnote').textContent = en ? 'Click a commit to compare against its parent.' : '커밋을 누르면 바로 앞 커밋과 비교합니다.';
  $('#hbase-lb').textContent = en ? 'Base' : '기준';
  $('#hhead-lb').textContent = en ? 'Head' : '비교';
  $<HTMLInputElement>('#cfilter').placeholder = en ? 'Filter commands' : '커맨드 거르기';
}

function updateViewText(en: boolean): void {
  $('#vt-impact').textContent = en ? 'Impact' : '영향 범위';
  $('#vt-graph').textContent = en ? 'Graph' : '그래프 지도';
  $('#vt-tree').textContent = en ? 'Call Tree' : '호출 트리';
  $('#d3').textContent = en ? 'Depth 3' : '3단계';
  $('#dall').textContent = en ? 'All' : '모두';
  $('#d1').textContent = en ? 'Collapse' : '접기';
  $('#optsum-lb').textContent = en ? 'Summaries' : '요약 보기';
  $('#opthub-lb').textContent = en ? 'Hide shared utils' : '공통 유틸 숨기기';
}

function updateGraphText(en: boolean): void {
  $('#gs-cmd').textContent = en ? 'Command' : '이 커맨드';
  $('#gs-all').textContent = en ? 'Repository' : '전체 저장소';
  $('#gemph-lb').textContent = en ? 'Highlight path' : '경로 강조';
  $('#gz-fit').textContent = en ? 'Fit' : '맞춤';
  $('#gz-sel').textContent = en ? 'Focus' : '선택';
  $('#gleg-btn').textContent = en ? 'Legend' : '범례';
}

function updateLegendText(en: boolean, cf: boolean): void {
  $('#lg-up').textContent = en ? 'Upstream callers' : '상류 호출 경로';
  $('#lg-down').textContent = en ? 'Downstream callees' : '하류 호출 대상';
  $('#lg-add').textContent = en ? 'Added' : '추가';
  $('#lg-mod').textContent = en ? 'Modified' : '수정';
  $('#lg-del').textContent = en ? 'Deleted' : '삭제';
  $('#gleg-hint').textContent = en ? 'Drag to pan · Scroll to zoom · Click any node to inspect details and source' : '드래그로 이동 · 휠로 확대/축소 · 노드를 누르면 우측 인스펙터에 상세와 코드가 열립니다';
  document.querySelectorAll('.ek.ek-mw').forEach(e => { e.textContent = en ? 'Middleware' : '미들웨어'; });
  document.querySelectorAll('.ek.ek-dyn').forEach(e => { e.textContent = cf ? (en ? 'Virtual' : '가상 호출') : (en ? 'dyn impl' : 'dyn 구현체'); });
  document.querySelectorAll('.ek.ek-chan').forEach(e => { e.textContent = en ? 'Channel · Task' : '채널 · 태스크'; });
  document.querySelectorAll('.ek.ek-net').forEach(e => { e.textContent = en ? 'Network' : '네트워크'; });
}

function centerTimeline(): void {
  const tl = $('#timeline'), pressed = tl.querySelector<HTMLElement>('[aria-pressed="true"]');
  if (pressed && pressed.parentElement && tl.scrollWidth > tl.clientWidth) tl.scrollLeft = pressed.parentElement.offsetLeft - tl.clientWidth / 2 + pressed.offsetWidth / 2;
}

function mountPanels(): void {
  render(Catalog, $('#catalog')); render(Head, $('#chead')); render(Inspector, $('#insp'));
  render(Results, $('#results')); render(Timeline, $('#timeline')); render(ImpactView, $('#impactview'));
  render(() => <For each={ctx().SAMPLES}>{(s, i) => <button type="button" data-sample={i()} onClick={() => { $('#spop').hidden = true; runSearch(s); }}>{s}</button>}</For>, $('#samples'));
  createEffect(() => {
    const S = snap(), ts = $('#tstats');
    $<HTMLButtonElement>('#gs-cmd').disabled = !S.CMDS.length;
    ts.textContent = isEn()
      ? S.CMDS.length.toLocaleString() + ' cmds · ' + Object.keys(S.F).length.toLocaleString() + ' fns'
      : '커맨드 ' + S.CMDS.length.toLocaleString() + ' · 함수 ' + Object.keys(S.F).length.toLocaleString();
    ts.hidden = false;
  });
  createEffect(() => {
    const C = ctx().COMMITS, on = diffOn(), B = hb(), Hd = hh(), D = diff();
    const opt = (i: number, sel: boolean) => '<option value="' + i + '"' + (sel ? ' selected' : '') + '>' + esc(C[i].sha.slice(0, 12)) + ' ' + esc(C[i].title) + '</option>';
    const base = $<HTMLSelectElement>('#hbase'), head = $<HTMLSelectElement>('#hhead'), btn = $('#hdiff');
    base.innerHTML = C.map((_, i) => i < C.length - 1 ? opt(i, i === B) : '').join('');
    head.innerHTML = C.map((_, i) => i ? opt(i, i === Hd) : '').join('');
    base.disabled = head.disabled = !on;
    btn.setAttribute('aria-pressed', String(on)); btn.textContent = on ? tr('비교 켜짐', 'Diff On') : tr('비교 꺼짐', 'Diff Off');
    const ht = $('#hist-toggle');
    const range = on ? C[B].sha.slice(0, 7) + '..' + C[Hd].sha.slice(0, 7) : C[Hd].sha.slice(0, 7);
    const vd = on && D ? ' v-' + D.verdict : '';
    ht.innerHTML = '<span class="hdot' + vd + '" aria-hidden="true"></span><span>' + esc(range) + '</span><svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true"><path d="M2 3.5L5 6.5L8 3.5" fill="none" stroke="currentColor" stroke-width="1.3"/></svg>';
    requestAnimationFrame(centerTimeline);
  });
  let booted = false;
  createEffect(() => {
    const l = lang(), en = l === 'en', cf = cFamily();
    document.documentElement.lang = l;
    $('#lang-toggle').dataset.lang = l;
    updateHeaderText(en);
    updateViewText(en);
    updateGraphText(en);
    updateLegendText(en, cf);
    if (booted) {
      renderTree(); markSelected(inspected());
      clearCachedLayouts(); if (view() === 'graph') renderGraph(true);
      refreshChartI18n();
    }
    booted = true;
  });
  createEffect(() => { $('#dlegend').hidden = !diff(); });
  createEffect(() => { const open = resultsOpen(); $('#results').hidden = !open; if (open) $('#spop').hidden = true; });
  createEffect(() => indexWhileIdle(snap()));
}

function bindControls(): void {
  bindTree(inspect);
  bindGraph(graphPick);
  const on = (id: string, f: () => void) => $('#' + id).addEventListener('click', f);
  on('d3', () => chooseDepth(3)); on('dall', () => chooseDepth(99)); on('d1', () => chooseDepth(1));
  on('vt-tree', () => setView('tree')); on('vt-graph', () => setView('graph')); on('vt-impact', () => setView('impact'));
  on('gs-cmd', () => setView('graph', 'cmd')); on('gs-all', () => setView('graph', 'all'));
  on('gz-in', () => zoomCenter(1.25)); on('gz-out', () => zoomCenter(0.8)); on('gz-fit', fit); on('gz-sel', focusSel);
  on('hdiff', toggleDiff);
  on('lang-toggle', toggleLang);
  $('#hbase').addEventListener('change', e => chooseBase(+(e.target as HTMLSelectElement).value));
  $('#hhead').addEventListener('change', e => chooseHead(+(e.target as HTMLSelectElement).value));
  $('#sform').addEventListener('submit', ev => { ev.preventDefault(); $('#spop').hidden = true; const q = $<HTMLInputElement>('#q').value.trim(); if (q) runSearch(q); });
  const qEl = $<HTMLInputElement>('#q'), spop = $('#spop');
  const syncSamples = () => { spop.hidden = !(ctx().SAMPLES.length && !resultsOpen() && !qEl.value.trim() && document.activeElement === qEl); };
  qEl.addEventListener('focus', syncSamples);
  qEl.addEventListener('input', syncSamples);
  const histBtn = $('#hist-toggle'), histEl = $('#hist');
  histBtn.addEventListener('click', () => {
    const open = histEl.hidden;
    histEl.hidden = !open;
    histBtn.setAttribute('aria-expanded', String(open));
    if (open) requestAnimationFrame(centerTimeline);
  });
  const themeBtn = $('#theme-toggle');
  const syncTheme = () => { themeBtn.setAttribute('aria-pressed', String(document.documentElement.dataset.theme === 'light')); };
  syncTheme();
  themeBtn.addEventListener('click', () => {
    const next = document.documentElement.dataset.theme === 'light' ? 'dark' : 'light';
    document.documentElement.dataset.theme = next;
    try { localStorage.setItem('repo-atlas-theme', next); } catch { /* private or file storage */ }
    syncTheme();
  });
  const legBtn = $('#gleg-btn'), legPop = $('#gleg-pop');
  legBtn.addEventListener('click', () => {
    const open = legPop.hidden;
    legPop.hidden = !open;
    legBtn.setAttribute('aria-expanded', String(open));
  });
  $('#cfilter').addEventListener('input', e => setFilter((e.target as HTMLInputElement).value));
  $('#optsum').addEventListener('change', e => $('#tree').classList.toggle('nosum', !(e.target as HTMLInputElement).checked));
  $('#opthub').addEventListener('change', e => $('#tree').classList.toggle('nohub', (e.target as HTMLInputElement).checked));
  $('#gemph').addEventListener('change', e => { setGEmph((e.target as HTMLInputElement).checked); applyHighlight(); });
  // a click outside search or legend popovers closes them
  document.addEventListener('click', ev => {
    const t = ev.target as Element;
    if (!t.closest('.searchbox')) spop.hidden = true;
    if (!t.closest('button') && !t.closest('.searchbox')) setResultsOpen(false);
    if (!legPop.hidden && !t.closest('#gleg-pop') && !t.closest('#gleg-btn')) { legPop.hidden = true; legBtn.setAttribute('aria-expanded', 'false'); }
  });
  document.addEventListener('keydown', ev => {
    if (ev.key === 'Escape') { setResultsOpen(false); spop.hidden = true; legPop.hidden = true; legBtn.setAttribute('aria-expanded', 'false'); }
  });
  let rzT: ReturnType<typeof setTimeout> | undefined;
  window.addEventListener('resize', () => { clearTimeout(rzT); rzT = setTimeout(() => { if (view() === 'graph') fit(); }, 150); });
}

function showHeader(): void {
  const { DATA, COMMITS } = ctx(), UI0 = DATA.ui || {}, HAS_HIST = COMMITS.length > 1;
  document.title = 'Repo Atlas · ' + DATA.repo.name;
  $('#reponame').textContent = DATA.repo.name;
  if (DATA.repo.badge) { $('#badge').textContent = DATA.repo.badge; $('#badge').hidden = false; }
  if (cFamily()) document.body.classList.add('cfam');
  if (UI0.catalogNote) { $('#catnote').textContent = UI0.catalogNote; $('#catnote').hidden = false; }
  $('#hist-toggle').hidden = !HAS_HIST; $('#hist').hidden = true; $('#vt-impact').hidden = !HAS_HIST;
}

function selectInitialView(V0: string, [C0, F0]: [string, string]): void {
  if (!C0) {
    renderTree();
    setView('graph', 'all');
    if (F0) inspect(F0);
  } else {
    selectCmd(C0, true);
    reveal(C0, F0, false);
    setView(V0 === 'tree' ? 'tree' : V0 === 'graph' || V0 === 'graph-all' || ctx().COMMITS.length <= 1 ? 'graph' : 'impact', V0 === 'graph-all' ? 'all' : 'cmd');
  }
  startChart(V0);
}

async function startApp(src: Source, help: Helper | null): Promise<void> {
  // the helper reads the data beside this page's engine, in case the first screen is a comparison
  if (help) await help.started(100);
  if (help && !help.read(src)) help = null;
  const atlas = ENG.load(src), DATA = atlas.DATA, COMMITS = atlas.commits;
  setCtx({
    DATA, atlas, CR: atlas.crateName, CRI: Object.fromEntries(DATA.crates.map((c, i) => [c.id, (i % 7) + 1])),
    COMMITS, TESTS: atlas.tests, COUPLINGS: atlas.couplings, POLICY: atlas.policy,
    PER_COMMIT: atlas.verdicts(),
    SAMPLES: (DATA.ui && DATA.ui.samples) || [],
  });
  // latest commit compared with its parent, unless the address says otherwise: the terminal app
  // (repo-atlas tui) opens #v=<view>&c=<command>&f=<function>&b=<base sha>&h=<head sha>
  const H0 = (location.hash || '').slice(1), P = H0.includes('=') ? new URLSearchParams(H0) : null;
  selectCommits(P);
  // the command and function shown first
  const UI0 = DATA.ui || {}, START = UI0.start || {}, pc = P && P.get('c'), pf = P && P.get('f');
  const firstPick = (S: Snap): [string, string] => {
    const C0 = pc && S.CMD[pc] ? pc : START.command && S.CMD[START.command] ? START.command : (S.CMDS[0]?.id ?? '');
    const F0 = pf && S.F[pf] ? pf : !pc && START.function && S.F[START.function] ? START.function : (C0 ? S.CMD[C0].root : (Object.keys(S.F)[0] ?? ''));
    return [C0, F0];
  };
  // what the first screen asks of the engine, asked while the helper makes the comparison
  const warm = (S: Snap) => {
    const [C0, F0] = firstPick(S);
    if (!C0) return;
    ENG.cmdStats(S, catalogTop(S)); ENG.summary(S, C0); ENG.shortest(S, C0).has(F0);
  };
  await loadFirst(help, warm);

  createRoot(mountPanels);
  bindControls();
  showHeader();

  selectInitialView(P ? P.get('v') || '' : H0, firstPick(snap()));
  (window as unknown as { atlas: object }).atlas = { DATA, computeDiff: (bi: number, hi: number) => atlas.diff(bi, hi), get D() { return diff(); } };
  // asked in the first frame: reading document.fonts.ready lays out the page
  requestAnimationFrame(() => (document.fonts && document.fonts.ready ? document.fonts.ready : Promise.resolve()).then(() => { clearCachedLayouts(); if (view() === 'graph') renderGraph(false); }));
}

// a second engine in a worker (engine.ts, pageHelper), started before the data is read
const HELP = ENG.pageHelper;
Promise.all([loadAtlasData(), loadEngine()]).then(([data]) => startApp(data, HELP)).catch(err => { if (HELP) HELP.close(); showLoadError(err); });
