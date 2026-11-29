// Repo Atlas viewer. The page holds no repository data of its own: repo-atlas pack puts it into the
// atlas-data element (packed, see atlas_model::packed; the code bodies apart in atlas-code, in
// chunks unpacked when a body in them is shown) and the engine into atlas-wasm. Served over http with
// no embedded data, the page reads atlas-data.json next to it instead (or ?data=<url>), and the
// engine from dist/.
import { createEffect, createRoot, For } from 'solid-js';
import { render } from 'solid-js/web';
import type { Helper, Snap, Source } from '../engine';
import {
  ENG, ctx, setCtx, diff, diffOn, setDiffOn, hb, setHb, hh, setHh, setFilter, resultsOpen, setResultsOpen, setGEmph, view, snap,
} from './store';
import { Catalog, Head, ImpactView, Inspector, Results, Timeline, catalogTop } from './panels';
import { cFamily, esc } from './text';
import { bindTree } from './tree';
import { bindGraph, applyHighlight, clearCachedLayouts, fit, focusSel, renderGraph, zoomCenter } from './graph';
import {
  chooseBase, chooseDepth, chooseHead, graphPick, inspect, loadFirst, reveal, runSearch, selectCmd, setView, toggleDiff,
} from './actions';
import { startChart } from './chart';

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
  // the command and function shown first
  const UI0 = DATA.ui || {}, START = UI0.start || {}, pc = P && P.get('c'), pf = P && P.get('f');
  const firstPick = (S: Snap): [string, string] => {
    const C0 = pc && S.CMD[pc] ? pc : START.command && S.CMD[START.command] ? START.command : S.CMDS[0].id;
    const F0 = pf && S.F[pf] ? pf : !pc && START.function && S.F[START.function] ? START.function : S.CMD[C0].root;
    return [C0, F0];
  };
  // what the first screen asks of the engine, asked while the helper makes the comparison
  const warm = (S: Snap) => { const [C0, F0] = firstPick(S); ENG.cmdStats(S, catalogTop(S)); ENG.summary(S, C0); ENG.shortest(S, C0).has(F0); };
  await loadFirst(help, warm);

  createRoot(() => {
    render(Catalog, $('#catalog')); render(Head, $('#chead')); render(Inspector, $('#insp'));
    render(Results, $('#results')); render(Timeline, $('#timeline')); render(ImpactView, $('#impactview'));
    render(() => <For each={ctx().SAMPLES}>{(s, i) => <button data-sample={i()} onClick={() => runSearch(s)}>{s}</button>}</For>, $('#samples'));
    createEffect(() => {
      const C = ctx().COMMITS, on = diffOn(), B = hb(), Hd = hh();
      const opt = (i: number, sel: boolean) => '<option value="' + i + '"' + (sel ? ' selected' : '') + '>' + esc(C[i].sha.slice(0, 12)) + ' ' + esc(C[i].title) + '</option>';
      const base = $<HTMLSelectElement>('#hbase'), head = $<HTMLSelectElement>('#hhead'), btn = $('#hdiff');
      base.innerHTML = C.map((_, i) => i < C.length - 1 ? opt(i, i === B) : '').join('');
      head.innerHTML = C.map((_, i) => i ? opt(i, i === Hd) : '').join('');
      base.disabled = head.disabled = !on;
      btn.setAttribute('aria-pressed', String(on)); btn.textContent = on ? '비교 켜짐' : '비교 꺼짐';
      // the commit shown to the middle of the history, before the frame is drawn (reading the sizes
      // here would lay out the page in the middle of the first drawing)
      requestAnimationFrame(() => {
        const tl = $('#timeline'), pressed = tl.querySelector<HTMLElement>('[aria-pressed="true"]');
        if (pressed && pressed.parentElement && tl.scrollWidth > tl.clientWidth) tl.scrollLeft = pressed.parentElement.offsetLeft - tl.clientWidth / 2 + pressed.offsetWidth / 2;
      });
    });
    createEffect(() => { $('#dlegend').hidden = !diff(); });
    createEffect(() => { $('#results').hidden = !resultsOpen(); });
    createEffect(() => indexWhileIdle(snap()));
  });

  bindTree(inspect);
  bindGraph(graphPick);
  const on = (id: string, f: () => void) => $('#' + id).addEventListener('click', f);
  on('d3', () => chooseDepth(3)); on('dall', () => chooseDepth(99)); on('d1', () => chooseDepth(1));
  on('vt-tree', () => setView('tree')); on('vt-graph', () => setView('graph')); on('vt-impact', () => setView('impact'));
  on('gs-cmd', () => setView('graph', 'cmd')); on('gs-all', () => setView('graph', 'all'));
  on('gz-in', () => zoomCenter(1.25)); on('gz-out', () => zoomCenter(0.8)); on('gz-fit', fit); on('gz-sel', focusSel);
  on('hdiff', toggleDiff);
  $('#hbase').addEventListener('change', e => chooseBase(+(e.target as HTMLSelectElement).value));
  $('#hhead').addEventListener('change', e => chooseHead(+(e.target as HTMLSelectElement).value));
  $('#sform').addEventListener('submit', ev => { ev.preventDefault(); const q = $<HTMLInputElement>('#q').value.trim(); if (q) runSearch(q); });
  $('#cfilter').addEventListener('input', e => setFilter((e.target as HTMLInputElement).value));
  $('#optsum').addEventListener('change', e => $('#tree').classList.toggle('nosum', !(e.target as HTMLInputElement).checked));
  $('#opthub').addEventListener('change', e => $('#tree').classList.toggle('nohub', (e.target as HTMLInputElement).checked));
  $('#gemph').addEventListener('change', e => { setGEmph((e.target as HTMLInputElement).checked); applyHighlight(); });
  // a click outside the search box (on anything but a button) closes the results
  document.addEventListener('click', ev => { const t = ev.target as Element; if (!t.closest('button') && !t.closest('.searchbox')) setResultsOpen(false); });
  document.addEventListener('keydown', ev => { if (ev.key === 'Escape') setResultsOpen(false); });
  let rzT: ReturnType<typeof setTimeout> | undefined;
  window.addEventListener('resize', () => { clearTimeout(rzT); rzT = setTimeout(() => { if (view() === 'graph') fit(); }, 150); });

  // header from data
  const V0 = P ? P.get('v') || '' : H0, HAS_HIST = COMMITS.length > 1;
  document.title = 'Repo Atlas · ' + DATA.repo.name;
  $('#reponame').textContent = DATA.repo.name;
  if (DATA.repo.badge) { $('#badge').textContent = DATA.repo.badge; $('#badge').hidden = false; }
  // C and C++ data: long names may break in the change chips too
  if (cFamily()) {
    document.body.classList.add('cfam');
    // the edge legends (the only edge tags on the page before the first command is drawn)
    document.querySelectorAll('.ek.ek-dyn').forEach(e => { e.textContent = '가상 호출'; });
  }
  if (UI0.searchPlaceholder) $<HTMLInputElement>('#q').placeholder = UI0.searchPlaceholder;
  if (UI0.catalogNote) { $('#catnote').textContent = UI0.catalogNote; $('#catnote').hidden = false; }
  $('#hist').hidden = !HAS_HIST; $('#vt-impact').hidden = !HAS_HIST;

  const [C0, F0] = firstPick(snap());
  selectCmd(C0, true);
  reveal(C0, F0, false);
  setView(V0 === 'tree' ? 'tree' : V0 === 'graph' || V0 === 'graph-all' || !HAS_HIST ? 'graph' : 'impact', V0 === 'graph-all' ? 'all' : 'cmd');
  startChart(V0);
  (window as unknown as { atlas: object }).atlas = { DATA, computeDiff: (bi: number, hi: number) => atlas.diff(bi, hi), get D() { return diff(); } };
  // asked in the first frame: reading document.fonts.ready lays out the page
  requestAnimationFrame(() => (document.fonts && document.fonts.ready ? document.fonts.ready : Promise.resolve()).then(() => { clearCachedLayouts(); if (view() === 'graph') renderGraph(false); }));
}

// a second engine in a worker (engine.ts, pageHelper), started before the data is read
const HELP = ENG.pageHelper;
Promise.all([loadAtlasData(), loadEngine()]).then(([data]) => startApp(data, HELP)).catch(err => { if (HELP) HELP.close(); showLoadError(err); });
