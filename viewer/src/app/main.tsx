// Repo Atlas viewer. The page holds no repository data of its own: repo-atlas pack puts it into the
// atlas-data element (gzip + base64 by default) and the engine into atlas-wasm. Served over http with
// no embedded data, the page reads atlas-data.json next to it instead (or ?data=<url>), and the
// engine from dist/.
import { createEffect, createRoot, For } from 'solid-js';
import { render } from 'solid-js/web';
import type { Atlas as Data } from '../schema';
import {
  ENG, ctx, setCtx, diff, diffOn, setDiffOn, hb, setHb, hh, setHh, setFilter, resultsOpen, setResultsOpen, setGEmph, view, snap,
} from './store';
import { Catalog, Head, ImpactView, Inspector, Results, Timeline } from './panels';
import { esc } from './text';
import { bindTree } from './tree';
import { bindGraph, applyHighlight, clearCachedLayouts, fit, focusSel, renderGraph, zoomCenter } from './graph';
import {
  chooseBase, chooseDepth, chooseHead, graphPick, inspect, loadFirst, reveal, runSearch, selectCmd, setView, toggleDiff,
} from './actions';

const ATLAS_SCHEMA = 'repo-atlas/1';
const $ = <T extends HTMLElement = HTMLElement>(s: string): T => document.querySelector(s) as T;

async function gunzipBase64(raw: string): Promise<Response> {
  if (typeof DecompressionStream === 'undefined') throw new Error('이 브라우저는 압축 해제(DecompressionStream)를 지원하지 않습니다. 최신 Chrome, Edge, Firefox, Safari로 여세요.');
  const bin = Uint8Array.from(atob(raw), c => c.charCodeAt(0));
  return new Response(new Blob([bin]).stream().pipeThrough(new DecompressionStream('gzip')));
}
// The WebAssembly engine: packed into the atlas-wasm element, or read from dist/ when served over http.
async function loadEngine(): Promise<void> {
  const el = document.getElementById('atlas-wasm');
  let bytes: ArrayBuffer;
  if (el && el.dataset.encoding === 'gzip+base64') bytes = await (await gunzipBase64((el.textContent || '').trim())).arrayBuffer();
  else if (/^https?:$/.test(location.protocol)) { const r = await fetch('dist/atlas.wasm'); if (!r.ok) throw new Error('dist/atlas.wasm을 읽지 못했습니다 (HTTP ' + r.status + '). scripts/build-viewer.sh로 만드세요.'); bytes = await r.arrayBuffer(); }
  else throw new Error('이 파일에는 계산 엔진이 없습니다. viewer/template.html은 그대로 열지 말고 repo-atlas pack으로 만드세요.');
  await ENG.init(bytes);
}
async function loadAtlasData(): Promise<Data> {
  const el = document.getElementById('atlas-data'), raw = el ? (el.textContent || '').trim() : '';
  let data: Data | null = null;
  if (el && el.dataset.encoding === 'gzip+base64') {
    data = JSON.parse(await (await gunzipBase64(raw)).text());
  } else if (raw && raw !== '__ATLAS_DATA__') {
    data = JSON.parse(raw);
  } else if (/^https?:$/.test(location.protocol)) {
    const url = new URLSearchParams(location.search).get('data') || 'atlas-data.json';
    const r = await fetch(url);
    if (!r.ok) throw new Error(url + '을 읽지 못했습니다 (HTTP ' + r.status + ').');
    data = await r.json();
  } else {
    throw new Error('이 파일에는 지도 데이터가 없습니다. viewer/template.html은 그대로 열지 말고 repo-atlas pack으로 데이터를 넣어 만드세요.');
  }
  if (!data || data.schema !== ATLAS_SCHEMA) throw new Error('데이터 형식이 맞지 않습니다. 기대한 형식은 ' + ATLAS_SCHEMA + ', 받은 형식은 ' + (data && data.schema) + '입니다.');
  return data;
}
function showLoadError(err: unknown): void {
  const m = $('#loadmsg');
  m.textContent = '지도를 열지 못했습니다. ' + (err instanceof Error ? err.message : String(err));
  m.hidden = false;
  console.error(err);
}

function startApp(DATA: Data): void {
  const atlas = ENG.load(DATA), COMMITS = atlas.commits;
  setCtx({
    DATA, atlas, CR: atlas.crateName, CRI: Object.fromEntries(DATA.crates.map((c, i) => [c.id, (i % 7) + 1])),
    COMMITS, TESTS: atlas.tests, COUPLINGS: atlas.couplings, POLICY: atlas.policy,
    PER_COMMIT: COMMITS.map((_, i) => i ? atlas.diff(i - 1, i).verdict : null),
    SAMPLES: (DATA.ui && DATA.ui.samples) || [],
  });
  // latest commit compared with its parent
  setHh(COMMITS.length - 1); setHb(Math.max(0, COMMITS.length - 2)); setDiffOn(COMMITS.length > 1);
  loadFirst();

  createRoot(() => {
    render(Catalog, $('#catalog')); render(Head, $('#chead')); render(Inspector, $('#insp'));
    render(Results, $('#results')); render(Timeline, $('#timeline')); render(ImpactView, $('#impactview'));
    render(() => <For each={ctx().SAMPLES}>{(s, i) => <button data-sample={i()} onClick={() => runSearch(s)}>{s}</button>}</For>, $('#samples'));
    createEffect(() => {
      const C = ctx().COMMITS, on = diffOn(), B = hb(), Hd = hh();
      const opt = (i: number, sel: boolean) => '<option value="' + i + '"' + (sel ? ' selected' : '') + '>' + C[i].sha + ' ' + esc(C[i].title) + '</option>';
      const base = $<HTMLSelectElement>('#hbase'), head = $<HTMLSelectElement>('#hhead'), btn = $('#hdiff');
      base.innerHTML = C.map((_, i) => i < C.length - 1 ? opt(i, i === B) : '').join('');
      head.innerHTML = C.map((_, i) => i ? opt(i, i === Hd) : '').join('');
      base.disabled = head.disabled = !on;
      btn.setAttribute('aria-pressed', String(on)); btn.textContent = on ? '비교 켜짐' : '비교 꺼짐';
      const tl = $('#timeline'), pressed = tl.querySelector<HTMLElement>('[aria-pressed="true"]');
      if (pressed && pressed.parentElement && tl.scrollWidth > tl.clientWidth) tl.scrollLeft = pressed.parentElement.offsetLeft - tl.clientWidth / 2 + pressed.offsetWidth / 2;
    });
    createEffect(() => { $('#dlegend').hidden = !diff(); });
    createEffect(() => { $('#results').hidden = !resultsOpen(); });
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
  const H0 = (location.hash || '').slice(1), UI0 = DATA.ui || {}, HAS_HIST = COMMITS.length > 1;
  document.title = 'Repo Atlas · ' + DATA.repo.name;
  $('#reponame').textContent = DATA.repo.name;
  if (DATA.repo.badge) { $('#badge').textContent = DATA.repo.badge; $('#badge').hidden = false; }
  if (UI0.searchPlaceholder) $<HTMLInputElement>('#q').placeholder = UI0.searchPlaceholder;
  if (UI0.catalogNote) { $('#catnote').textContent = UI0.catalogNote; $('#catnote').hidden = false; }
  $('#hist').hidden = !HAS_HIST; $('#vt-impact').hidden = !HAS_HIST;

  const S = snap(), START = UI0.start || {}, C0 = START.command && S.CMD[START.command] ? START.command : S.CMDS[0].id;
  selectCmd(C0, true);
  reveal(C0, START.function && S.F[START.function] ? START.function : S.CMD[C0].root, false);
  setView(H0 === 'tree' ? 'tree' : H0 === 'graph' || H0 === 'graph-all' || !HAS_HIST ? 'graph' : 'impact', H0 === 'graph-all' ? 'all' : 'cmd');
  (window as unknown as { atlas: object }).atlas = { DATA, computeDiff: (bi: number, hi: number) => atlas.diff(bi, hi), get D() { return diff(); } };
  (document.fonts && document.fonts.ready ? document.fonts.ready : Promise.resolve()).then(() => { clearCachedLayouts(); if (view() === 'graph') renderGraph(false); });
}

Promise.all([loadAtlasData(), loadEngine()]).then(([data]) => startApp(data)).catch(showLoadError);
