// The state chart tab (DATA-SCHEMA 11장, BUILD-GUIDE 4장), shown only when the data has a
// statechart: the TLA+ state graph laid out like the graph map (atlas-layout, ranks from the initial
// states), the functions each transition's action names, and the bug path from report.md. Clicking
// a transition marks its functions on the graph map and switches to it; the function detail lists
// the transitions a function implements. Everything here is new markup: data without a chart
// draws nothing of it.
import { For, createSignal, type JSX } from 'solid-js';
import { render } from 'solid-js/web';
import type { Statechart } from '../schema';
import { ENG, ctx, snap, type View } from './store';
import { esc } from './text';
import { isEn, tr } from './i18n';
import { inspect, reveal, setView, viewHooks } from './actions';
import { mapHooks } from './graph';

const chart = (): Statechart | undefined => ctx().DATA.statechart;
/** the selected transition (its index), the selected state, and whether the bug path is marked */
const [sel, setSel] = createSignal<number | null>(null);
const [selState, setSelState] = createSignal<string | null>(null);
const [bugOn, setBugOn] = createSignal(false);

const actionOf = (sc: Statechart, name: string) => sc.actions.find(a => a.name === name);
const stateOf = (sc: Statechart, id: string) => sc.states.find(s => s.id === id);
/** a state's label on one line */
const short = (sc: Statechart, id: string): string => { const s = stateOf(sc, id); return s ? s.label.split('\n').join(', ') : id; };
/** the steps of the bug path as transition indexes (-1 where the data names none) */
function bugSteps(sc: Statechart): number[] {
  const b = sc.bug; if (!b) return [];
  return b.actions.map((a, i) => sc.transitions.findIndex(t => t.from === b.states[i] && t.to === b.states[i + 1] && t.action === a));
}
const fnsOfActions = (sc: Statechart, names: string[]): string[] =>
  [...new Set(names.flatMap(n => (actionOf(sc, n) || { functions: [] }).functions))];
/** the functions marked on the map: the selected transition's, and the bug path's */
function marked(): { impl: Set<string>; bug: Set<string> } {
  const sc = chart(), i = sel();
  if (!sc) return { impl: new Set(), bug: new Set() };
  return {
    impl: new Set(i === null ? [] : fnsOfActions(sc, [sc.transitions[i].action])),
    bug: new Set(bugOn() && sc.bug ? fnsOfActions(sc, sc.bug.actions) : []),
  };
}

/** Shows functions on the graph map: under the command that reaches most of them, or on the
 * whole repository's map when none does. False when the snapshot has none of them. */
function showOnMap(fns: string[]): boolean {
  const S = snap(), have = fns.filter(f => S.F[f]);
  if (!have.length) return false;
  const score = new Map<string, number>();
  for (const f of have) for (const k of ENG.kinship(S, f)) score.set(k.c.id, (score.get(k.c.id) || 0) + 1);
  let best: string | null = null, n = 0;
  for (const c of S.CMDS) { const s = score.get(c.id) || 0; if (s > n) { n = s; best = c.id; } }
  if (best) {
    const sp = ENG.shortest(S, best), target = have.find(f => sp.has(f)) as string;
    reveal(best, target, false);
    setView('graph', 'cmd');
  } else {
    inspect(have[0]);
    setView('graph', 'all');
  }
  return true;
}
/** A transition chosen on the chart or in a list: marked, and shown on the map when it has functions. */
export function pickTransition(i: number, toMap = true): void {
  const sc = chart(); if (!sc) return;
  setSel(i); setSelState(null); drawMarks();
  if (toMap) showOnMap(fnsOfActions(sc, [sc.transitions[i].action]));
}
/** Opens the chart tab with transition i selected. */
export function openTransition(i: number): void { setSel(i); setSelState(null); setView('chart'); }

// ---- the map: marks after each highlight pass
function markMap(): void {
  const svg = document.getElementById('gsvg'); if (!svg) return;
  const { impl, bug } = marked();
  svg.querySelectorAll<SVGGElement>('.gn').forEach(g => {
    const id = g.dataset.id || '';
    g.classList.toggle('sc-impl', impl.has(id)); g.classList.toggle('sc-bug', bug.has(id));
  });
  const lg = document.getElementById('sc-lg');
  if (lg) lg.hidden = !impl.size && !bug.size;
}

// ---- the chart, drawn by hand like the graph map
interface Laid { nodes: Map<string, { x: number; y: number; w: number; h: number }>; edges: { x: number; y: number }[][]; w: number; h: number }
let LAID: Laid | null = null;
const MONO = '500 12px "JetBrains Mono", ui-monospace, monospace';
const mctx = document.createElement('canvas').getContext('2d');
const tw = (s: string): number => { if (!mctx) return s.length * 7.3; mctx.font = MONO; return mctx.measureText(s).width || s.length * 7.3; };
const fx = (v: number): string => v.toFixed(1);

function lay(sc: Statechart): Laid {
  if (LAID) return LAID;
  // ranks: steps from the initial states (the first state when none is marked); unreached states below
  const idx = new Map(sc.states.map((s, i) => [s.id, i]));
  const rank = sc.states.map(() => -1);
  let q = sc.states.map((s, i) => (s.init ? i : -1)).filter(i => i >= 0);
  if (!q.length && sc.states.length) q = [0];
  for (const i of q) rank[i] = 0;
  while (q.length) {
    const next: number[] = [];
    for (const i of q) for (const t of sc.transitions) if (t.from === sc.states[i].id) { const j = idx.get(t.to); if (j !== undefined && rank[j] < 0) { rank[j] = rank[i] + 1; next.push(j); } }
    q = next;
  }
  const deepest = Math.max(0, ...rank);
  const nodes = sc.states.map((s, i) => { const lines = s.label.split('\n'); return [Math.max(...lines.map(l => tw(l))) + 28, lines.length * 17 + 16, rank[i] < 0 ? deepest + 1 : rank[i], 0] as [number, number, number, number]; });
  const edges = sc.transitions.map(t => [idx.get(t.from) ?? 0, idx.get(t.to) ?? 0] as [number, number]);
  const p = ENG.layout(nodes, edges, 1);
  const out: Laid = { nodes: new Map(), edges: [], w: p.w, h: p.h };
  sc.states.forEach((s, i) => out.nodes.set(s.id, { x: p.nodes[i][0], y: p.nodes[i][1], w: nodes[i][0], h: nodes[i][1] }));
  for (const e of p.edges) { const pts: { x: number; y: number }[] = []; for (let j = 0; j < e.length; j += 2) pts.push({ x: e[j], y: e[j + 1] }); out.edges.push(pts); }
  spread(sc, out);
  return (LAID = out);
}
/** Transitions between the same two states (either way) get one route from the layout, their ends a
 * port apart, so they read as one line. Each is bowed to its own side, far enough from the others
 * for the action labels to sit side by side; the ends stay at the layout's ports. */
function spread(sc: Statechart, out: Laid): void {
  const groups = new Map<string, number[]>();
  sc.transitions.forEach((t, i) => {
    if (t.from === t.to || !out.edges[i] || out.edges[i].length < 2) return;
    const k = t.from < t.to ? t.from + '\n' + t.to : t.to + '\n' + t.from;
    const g = groups.get(k); if (g) g.push(i); else groups.set(k, [i]);
  });
  for (const [k, g] of groups) {
    if (g.length < 2) continue;
    const [ia, ib] = k.split('\n'), A = out.nodes.get(ia), B = out.nodes.get(ib); if (!A || !B) continue;
    // the side to move along: across the ranks (states in one rank: down)
    const [nx, ny] = Math.abs(B.y - A.y) > 1 ? [1, 0] : [0, 1];
    const lines = g.map(i => { const p = out.edges[i].map(q => ({ ...q })); const back = sc.transitions[i].from !== ia; return { i, back, p: back ? p.reverse() : p }; });
    const side = (p: { x: number; y: number }[]) => ((p[0].x + p[p.length - 1].x) / 2) * nx + ((p[0].y + p[p.length - 1].y) / 2) * ny;
    lines.sort((a, b) => side(a.p) - side(b.p) || a.i - b.i);
    const gap = Math.min(90, Math.max(...g.map(i => tw(sc.transitions[i].action) + 16)) + 8);
    lines.forEach((l, j) => {
      const o = (j - (g.length - 1) / 2) * gap, p = l.p, last = p.length - 1;
      const a = p[0], b = p[last];
      let q: { x: number; y: number }[];
      // between neighbouring ranks one arc (its control twice as far out as the curve gets);
      // a longer route keeps its bends, moved aside
      if (p.length <= 5) q = [a, { x: (a.x + b.x) / 2 + nx * 2 * o, y: (a.y + b.y) / 2 + ny * 2 * o }, b];
      else q = [a, ...p.slice(1, last).map(v => ({ x: v.x + nx * o, y: v.y + ny * o })), b];
      out.edges[l.i] = l.back ? q.reverse() : q;
    });
  }
}
function pathD(p: { x: number; y: number }[]): string {
  let d = 'M' + fx(p[0].x) + ',' + fx(p[0].y);
  if (p.length === 2) return d + 'L' + fx(p[1].x) + ',' + fx(p[1].y);
  for (let i = 1; i < p.length - 1; i++) {
    const last = i === p.length - 2, ex = last ? p[i + 1].x : (p[i].x + p[i + 1].x) / 2, ey = last ? p[i + 1].y : (p[i].y + p[i + 1].y) / 2;
    d += 'Q' + fx(p[i].x) + ',' + fx(p[i].y) + ' ' + fx(ex) + ',' + fx(ey);
  }
  return d;
}
/** where an edge's label goes: the middle of its points */
function mid(p: { x: number; y: number }[]): { x: number; y: number } {
  const k = p.length;
  return k % 2 ? p[(k - 1) / 2] : { x: (p[k / 2 - 1].x + p[k / 2].x) / 2, y: (p[k / 2 - 1].y + p[k / 2].y) / 2 };
}
function drawChart(): void {
  const sc = chart(), svg = document.getElementById('scsvg'); if (!sc || !svg) return;
  const L = lay(sc);
  let s = '<defs><marker id="sc-ar" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0,1 L9,5 L0,9 z" class="sc-mk"/></marker>' +
    '<marker id="sc-ar-on" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0,1 L9,5 L0,9 z" class="sc-mk-on"/></marker></defs>';
  let labels = '';
  sc.transitions.forEach((t, i) => {
    const p = L.edges[i]; if (!p || p.length < 2) return;
    const m = mid(p), w = tw(t.action) + 16, title = '<title>' + esc(t.action + ': ' + short(sc, t.from) + ' → ' + short(sc, t.to)) + '</title>';
    s += '<g class="st" data-t="' + i + '">' + title + '<path class="st-hit" d="' + pathD(p) + '"/><path class="st-line" d="' + pathD(p) + '" marker-end="url(#sc-ar)"/></g>';
    labels += '<g class="st stl" data-t="' + i + '" data-w="' + fx(w) + '" tabindex="0" role="button" transform="translate(' + fx(m.x) + ',' + fx(m.y) + ')">' + title +
      '<rect class="st-lb" x="' + fx(-w / 2) + '" y="-10" width="' + fx(w) + '" height="20" rx="0"/><text y="4" text-anchor="middle">' + esc(t.action) + '</text></g>';
  });
  for (const st of sc.states) {
    const n = L.nodes.get(st.id); if (!n) continue;
    const x = n.x - n.w / 2, y = n.y - n.h / 2;
    s += '<g class="ss' + (st.init ? ' init' : '') + '" data-s="' + esc(st.id) + '" tabindex="0" role="button" transform="translate(' + fx(x) + ',' + fx(y) + ')"><title>' + esc((st.init ? tr('시작 상태 · ', 'Initial state · ') : '') + short(sc, st.id)) + '</title>' +
      (st.init ? '<circle class="ss-start" cx="' + fx(n.w / 2) + '" cy="-24" r="6"/><path class="ss-startline" d="M' + fx(n.w / 2) + ',-18 L' + fx(n.w / 2) + ',-3" marker-end="url(#sc-ar)"/>' : '') +
      '<rect class="box" width="' + fx(n.w) + '" height="' + fx(n.h) + '" rx="2"/>' +
      st.label.split('\n').map((l, j) => '<text x="14" y="' + (22 + j * 17) + '">' + esc(l) + '</text>').join('') + '</g>';
  }
  svg.setAttribute('viewBox', '0 0 ' + fx(L.w) + ' ' + fx(L.h)); svg.setAttribute('width', fx(L.w)); svg.setAttribute('height', fx(L.h));
  svg.innerHTML = s + labels;
  placeLabels(svg, L);
  drawMarks();
}
/** Moves each action label along its drawn edge to the first spot that covers no state and no
 * label placed before it (the middle when every spot does). */
function placeLabels(svg: Element, L: Laid): void {
  const boxes: { x: number; y: number; w: number; h: number }[] = [...L.nodes.values()].map(n => ({ x: n.x - n.w / 2 - 2, y: n.y - n.h / 2 - 2, w: n.w + 4, h: n.h + 4 }));
  const hits = (b: { x: number; y: number; w: number; h: number }) => boxes.some(o => b.x < o.x + o.w && o.x < b.x + b.w && b.y < o.y + o.h && o.y < b.y + b.h);
  svg.querySelectorAll<SVGGElement>('.stl').forEach(g => {
    const line = svg.querySelector<SVGPathElement>('.st:not(.stl)[data-t="' + g.dataset.t + '"] .st-line'), w = Number(g.dataset.w);
    if (!line || typeof line.getTotalLength !== 'function') return;
    const len = line.getTotalLength();
    let spot: { x: number; y: number } | null = null, first: { x: number; y: number } | null = null;
    // along the edge first, then beside it (left, right) for edges squeezed between states
    for (const dx of [0, -(w / 2 + 6), w / 2 + 6]) {
      for (const f of [0.5, 0.42, 0.58, 0.34, 0.66, 0.26, 0.74, 0.18, 0.82]) {
        const q = line.getPointAtLength(len * f), p = { x: q.x + dx, y: q.y }, b = { x: p.x - w / 2, y: p.y - 10, w, h: 20 };
        if (!first) first = p;
        if (!hits(b)) { spot = p; break; }
      }
      if (spot) break;
    }
    const at = spot || first; if (!at) return;
    g.setAttribute('transform', 'translate(' + fx(at.x) + ',' + fx(at.y) + ')');
    boxes.push({ x: at.x - w / 2 - 2, y: at.y - 12, w: w + 4, h: 24 });
  });
}
/** the selection and the bug path on the drawn chart */
function drawMarks(): void {
  const sc = chart(), svg = document.getElementById('scsvg'); if (!sc || !svg) return;
  const i = sel(), steps = new Set(bugOn() ? bugSteps(sc) : []), bugStates = new Set(bugOn() && sc.bug ? sc.bug.states : []);
  const last = bugOn() && sc.bug ? sc.bug.states[sc.bug.states.length - 1] : null;
  svg.querySelectorAll<SVGGElement>('.st').forEach(g => {
    const k = Number(g.dataset.t), on = k === i;
    g.classList.toggle('on', on); g.classList.toggle('bug', steps.has(k));
    const line = g.querySelector('.st-line'); if (line) line.setAttribute('marker-end', 'url(#sc-ar' + (on || steps.has(k) ? '-on' : '') + ')');
  });
  svg.querySelectorAll<SVGGElement>('.ss').forEach(g => {
    const id = g.dataset.s || '';
    g.classList.toggle('on', id === selState()); g.classList.toggle('bug', bugStates.has(id)); g.classList.toggle('bad', id === last);
  });
}

// ---- the panel under the chart
function FnButton(p: { id: string; off?: boolean; lib?: boolean }): JSX.Element {
  const f = snap().F[p.id];
  if (!f) return <span class="sc-fn missing" title={tr('이 스냅샷에 없는 함수', 'Function not in this snapshot')}>{p.id}</span>;
  return <button type="button" class={'sc-fn' + (p.off ? ' off' : p.lib ? ' lib' : '')} data-scfn={p.id} title={f.sum} onClick={() => showOnMap([p.id])}>{f.name}{p.off ? <small>{tr('경로 밖', 'Off path')}</small> : p.lib ? <small>{tr('라이브러리가 부름', 'Library-called')}</small> : null}</button>;
}
function chartSelection(sc: Statechart, t: Statechart['transitions'][number] | null, st: string | null,
  off: (id: string) => boolean, lib: (id: string) => boolean): JSX.Element {
  return t ? <section class="sc-sel"><h3><span class="sc-act">{t.action}</span> {short(sc, t.from)} → {short(sc, t.to)}</h3>
    {(() => { const a = actionOf(sc, t.action); return a && a.functions.length ? <>{a.note ? <p class="explain">{a.note}</p> : null}<div class="sc-fns">{a.functions.map(id => <FnButton id={id} off={off(id)} lib={lib(id)} />)}</div>
      <p class="explain">{tr('함수를 누르면 그 함수가 있는 그래프 지도로 갑니다. 전이를 누르면 구현 함수 전부가 지도에 표시됩니다.', 'Click a function to jump to it on the graph map. Selecting a transition highlights all its implementing functions.')}</p></>
      : <p class="empty">{tr('trace.json에 이 action을 구현하는 함수가 없습니다.', 'No implementing functions mapped for this action in trace.json.')}</p>; })()}</section>
    : st ? <section class="sc-sel"><h3>{short(sc, st)}</h3>
      <div class="sc-list">{sc.transitions.map((x, k) => x.from === st || x.to === st ? <button type="button" data-sct={k} onClick={() => pickTransition(k, false)}><span class="sc-act">{x.action}</span>{x.from === st ? '→ ' + short(sc, x.to) : '← ' + short(sc, x.from)}</button> : null)}</div></section>
    : <p class="explain sc-hint">{tr('전이(화살표의 action 이름)를 누르면 구현 함수가 그래프 지도에 표시됩니다. 상태를 누르면 드나드는 전이가 보입니다.', 'Click a transition label to mark its implementing functions on the graph map. Click a state to list incoming/outgoing transitions.')}</p>;
}

function ChartPanel(): JSX.Element {
  return <>{(() => {
    const sc = chart(); if (!sc) return null;
    const S = snap(), i = sel(), st = selState(), t = i === null ? null : sc.transitions[i];
    // no command reaches it: library code calls it (libTrait, or under such a function), or nothing does
    const how = (id: string) => (S.F[id] ? ENG.reached(S, id) : null);
    const off = (id: string) => how(id) === 'nowhere', lib = (id: string) => { const r = how(id); return r === 'library' || r === 'underLibrary'; };
    const unmapped = sc.actions.filter(a => !a.functions.length), unused = sc.actions.filter(a => !sc.transitions.some(x => x.action === a.name));
    const offPath = sc.actions.filter(a => a.functions.some(off)), libPath = sc.actions.filter(a => a.functions.some(lib));
    const steps = bugSteps(sc);
    return <>
      {chartSelection(sc, t, st, off, lib)}
      <section><h3 class="sh"><span>{tr('action과 구현 함수', 'Actions & Implementations')}</span><span>{sc.actions.length}</span></h3>
        <div class="sc-table"><For each={sc.actions}>{a => <div class="sc-row"><span class="sc-act">{a.name}</span><span class="sc-n">{isEn() ? sc.transitions.filter(x => x.action === a.name).length + ' trans' : '전이 ' + sc.transitions.filter(x => x.action === a.name).length}</span>
          <div class="sc-fns">{a.functions.length ? a.functions.map(id => <FnButton id={id} off={off(id)} lib={lib(id)} />) : <span class="empty">{tr('구현 함수 없음', 'Unmapped')}</span>}</div></div>}</For></div>
        {unmapped.length ? <p class="sc-warn">{tr('구현 함수가 없는 action ', 'Unmapped actions ') + unmapped.length}: {unmapped.map(a => a.name).join(', ')}</p> : null}
        {offPath.length ? <p class="sc-warn">{tr('어느 커맨드에서도 닿지 않는 함수가 있는 action ', 'Actions with unreachable functions ') + offPath.length}: {offPath.map(a => a.name + ' (' + a.functions.filter(off).map(id => S.F[id].name).join(', ') + ')').join(', ')}</p> : null}
        {libPath.length ? <p class="sc-lib">{tr('어느 커맨드에서도 닿지 않고 라이브러리 코드가 부르는 함수가 있는 action ', 'Actions with library-called functions ') + libPath.length}: {libPath.map(a => a.name + ' (' + a.functions.filter(lib).map(id => S.F[id].name).join(', ') + ')').join(', ')}</p> : null}
        {unused.length ? <p class="sc-warn">{tr('전이가 없는 action ', 'Actions without transitions ') + unused.length}: {unused.map(a => a.name).join(', ')}</p> : null}
      </section>
      {sc.bug ? <section><h3 class="sh"><span>{tr('버그 경로', 'Bug Trace')}</span></h3>{sc.bug.invariant ? <p class="sc-warn">report.md: <b class="mono">{sc.bug.invariant}</b> {isEn() ? 'violated in ' + sc.bug.actions.length + ' steps' : '위반까지 ' + sc.bug.actions.length + '단계'}</p> : null}
        <ol class="sc-bugs">{sc.bug.actions.map((a, k) => <li><button type="button" data-scbug={k} onClick={() => { setBugOn(true); if (steps[k] >= 0) pickTransition(steps[k], false); else drawMarks(); }}><span class="sc-act">{a}</span>{short(sc, (sc.bug as NonNullable<Statechart['bug']>).states[k])} → {short(sc, (sc.bug as NonNullable<Statechart['bug']>).states[k + 1])}</button></li>)}</ol>
        <button type="button" class="sc-go" id="sc-bugmap" onClick={() => { setBugOn(true); drawMarks(); showOnMap(fnsOfActions(sc, (sc.bug as NonNullable<Statechart['bug']>).actions)); }}>{tr('버그 경로의 함수를 그래프 지도에서 보기', 'Show bug trace functions on graph map')}</button></section> : null}
      {sc.invariants && sc.invariants.length ? <section><h3 class="sh"><span>{tr('규칙(INVARIANT)', 'Invariants')}</span><span>{sc.invariants.length}</span></h3>
        <div class="sc-table">{sc.invariants.map(v => <div class="sc-row"><span class="sc-act">{v.name}</span><span class="sc-n"></span><div class="sc-fns">{(v.functions || []).map(id => <FnButton id={id} />)}{(v.tests || []).map(n => <span class="sc-test">{n}</span>)}{!(v.functions || []).length && !(v.tests || []).length ? <span class="empty">{tr('검사 함수나 테스트 없음', 'No check function or test')}</span> : null}</div></div>)}</div></section> : null}
      {sc.variables && sc.variables.length ? <section><h3 class="sh"><span>{tr('상태 변수', 'State Variables')}</span></h3>
        <div class="sc-table">{sc.variables.map(v => <div class="sc-row"><span class="sc-act">{v.name}</span><span class="sc-n"></span><div class="sc-fns">{(v.maps || []).length ? (v.maps || []).map(m => <span class="sc-test">{m}</span>) : <span class="empty">{tr('trace.json에 없음', 'Not in trace.json')}</span>}</div></div>)}</div></section> : null}
    </>;
  })()}</>;
}

/** The function detail's part: the transitions this function implements, and the rules it checks. */
export function ChartSection(p: { id: string }): JSX.Element {
  const sc = chart(); if (!sc) return null;
  const acts = new Set(sc.actions.filter(a => a.functions.includes(p.id)).map(a => a.name));
  const rules = (sc.invariants || []).filter(v => (v.functions || []).includes(p.id));
  if (!acts.size && !rules.length) return null;
  const steps = new Set(bugSteps(sc));
  return <section class="sc-insp"><h3 class="sh"><span>{tr('이 함수가 구현하는 전이', 'Transitions Implemented')}</span><span>{acts.size ? sc.transitions.filter(t => acts.has(t.action)).length : 0}</span></h3>
    {acts.size ? <div class="sc-list">{sc.transitions.map((t, k) => acts.has(t.action) ? <button type="button" data-sctrans={k} onClick={() => openTransition(k)}><span class="sc-act">{t.action}</span>{short(sc, t.from)} → {short(sc, t.to)}{steps.has(k) ? <small class="sc-bugtag">{tr('버그 경로', 'Bug trace')}</small> : null}</button> : null)}</div> : <p class="empty">{tr('없음', 'None')}</p>}
    {rules.length ? <p class="explain">{tr('이 함수가 지키는 규칙: ', 'Invariants checked: ')}{rules.map(v => v.name).join(', ')}</p> : null}
    <p class="explain">{isEn() ? 'Mapped from trace.json for state chart ' + sc.name + '.' : '상태 차트 ' + sc.name + '의 trace.json 매핑입니다.'}</p></section>;
}

const CSS = String.raw`
#chartview { display: flex; flex-direction: column; padding: 0 14px 32px; }
.scwrap { flex: none; position: relative; overflow: auto; border: 1px solid var(--line-strong); background: var(--bg);
  background-image: radial-gradient(circle, var(--grid) 1px, transparent 1px); background-size: 24px 24px;
  max-height: clamp(360px, calc(100vh - 340px), 900px); }
#scsvg { display: block; margin: 0 auto; }
.ss { cursor: pointer; }
.ss .box { fill: var(--panel); stroke: var(--line-strong); stroke-width: 1.2; }
.ss.init .box { stroke: var(--fg); stroke-width: 2; }
.ss text { fill: var(--fg); font: 500 12px var(--f-mono); }
.ss:hover .box, .ss:focus-visible .box { stroke: var(--fg); stroke-width: 1.8; }
.ss:focus { outline: none; }
.ss.on .box { fill: var(--inv-bg); stroke: var(--inv-bg); stroke-width: 2; }
.ss.on text { fill: var(--inv-fg); }
.ss.bug .box { stroke: var(--d-del); stroke-width: 2.2; }
.ss.bad .box { fill: var(--d-del-soft); }
.ss-start { fill: var(--fg); }
.ss-startline { stroke: var(--fg); stroke-width: 1.3; fill: none; }
.st { cursor: pointer; }
.st:focus { outline: none; }
.st-hit { fill: none; stroke: transparent; stroke-width: 12; }
.st-line { fill: none; stroke: var(--edge); stroke-width: 1.5; }
.st-lb { fill: var(--panel); stroke: var(--line-strong); }
.st text { fill: var(--fg); font: 500 11.5px var(--f-mono); }
.st:hover .st-line, .st:focus-visible .st-line { stroke: var(--fg); }
.st:hover .st-lb, .st:focus-visible .st-lb { stroke: var(--fg); }
.st.bug .st-line { stroke: var(--d-del); stroke-width: 2.4; }
.st.bug .st-lb { stroke: var(--d-del); fill: var(--d-del-soft); }
.st.on .st-line { stroke: var(--k-dyn); stroke-width: 2.6; }
.st.on .st-lb { stroke: var(--k-dyn); fill: var(--k-dyn-soft); }
.sc-mk { fill: var(--edge); } .sc-mk-on { fill: var(--fg); }
#scinfo section { display: flex; flex-direction: column; gap: 8px; padding-block: 12px; border-bottom: 1px solid var(--line); }
#scinfo section:last-child { border-bottom: 0; }
#scinfo h3 { margin: 0; font-size: 13.5px; font-weight: 600; font-family: var(--f-mono); overflow-wrap: anywhere; }
#scinfo h3.sh { display: flex; justify-content: space-between; font-size: 11px; color: var(--muted); letter-spacing: .05em; }
.sc-hint { padding-top: 10px; }
.sc-act { font: 600 12px var(--f-mono); color: var(--k-dyn); margin-right: 8px; }
.sc-table { display: grid; grid-template-columns: max-content max-content minmax(0, 1fr); gap: 6px 12px; align-items: baseline; }
.sc-row { display: contents; }
.sc-n { font-family: var(--f-mono); font-size: 11px; color: var(--muted); white-space: nowrap; font-variant-numeric: tabular-nums; }
.sc-fns { display: flex; flex-wrap: wrap; gap: 4px 6px; }
.sc-fn { font: 500 11.5px var(--f-mono); padding: 1px 7px; border: 1px solid var(--line); background: var(--panel); overflow-wrap: anywhere; text-align: left; }
.sc-fn:hover { background: var(--inv-bg); color: var(--inv-fg); border-color: var(--inv-bg); }
.sc-fn.off { border-color: var(--d-mod); background: var(--d-mod-soft); }
.sc-fn.lib { border-style: dashed; }
.sc-fn.lib small { color: var(--muted); }
.sc-lib { margin: 0; font-size: 12px; color: var(--muted); }
.sc-fn small, .sc-bugtag { flex: none; margin-left: 6px; font: 600 10px var(--f-mono); color: var(--d-mod); }
.sc-bugtag { color: var(--d-del); }
.sc-fn.missing { color: var(--faint); text-decoration: line-through; }
.sc-test { font: 500 11.5px var(--f-mono); padding: 1px 7px; border: 1px solid var(--line); overflow-wrap: anywhere; }
.sc-warn { margin: 0; font-size: 12px; color: var(--d-mod); }
.sc-list { display: grid; gap: 2px; }
.sc-list button .sc-act, .sc-bugs button .sc-act { flex: none; }
.sc-list button, .sc-bugs button { display: flex; align-items: baseline; gap: 2px; text-align: left; padding: 3px 4px; font: 500 12px var(--f-mono); overflow-wrap: anywhere; }
.sc-list button:hover, .sc-bugs button:hover { background: var(--sunk); }
.sc-bugs { margin: 0; padding-left: 22px; display: grid; gap: 2px; font-size: 12px; color: var(--muted); }
.sc-go { align-self: flex-start; font-family: var(--f-mono); font-size: 11.5px; padding: 4px 10px; border: 1px solid var(--line-strong); background: var(--panel); }
.sc-go:hover { background: var(--inv-bg); color: var(--inv-fg); border-color: var(--inv-bg); }
.gn.sc-impl .box { stroke: var(--k-dyn); stroke-width: 3; }
.gn.sc-bug .box { fill: var(--d-del-soft); }
.gn.sc-bug:not(.sc-impl) .box { stroke: var(--d-del); stroke-width: 2.4; }
.gn.sc-impl.dim, .gn.sc-bug.dim { opacity: .85; }
#sc-lg button { font-family: var(--f-mono); font-size: 11px; color: var(--fg); text-decoration: underline; margin-left: 4px; }
`;

function refreshChartLegend(sc: Statechart): void {
  const lgSel = document.getElementById('sc-lg-sel');
  if (lgSel) lgSel.textContent = tr('선택한 전이', 'Selected transition');
  const lgBug = document.getElementById('sc-lg-bug');
  if (lgBug && sc.bug) lgBug.textContent = isEn() ? 'Bug trace' + (sc.bug.invariant ? ' (' + sc.bug.invariant + ' violated)' : '') : '버그 경로' + (sc.bug.invariant ? ' (' + sc.bug.invariant + ' 위반)' : '');
  const lgTxt = document.getElementById('sc-lg-txt'), lgClr = document.getElementById('sc-lg-clr');
  if (lgTxt) lgTxt.textContent = tr('상태 차트 전이의 구현 함수', 'State chart transition impl');
  if (lgClr) lgClr.textContent = tr('지우기', 'Clear');
}

/** Updates static state-chart DOM labels when UI language toggles. */
export function refreshChartI18n(): void {
  const sc = chart(); if (!sc) return;
  const tab = document.getElementById('vt-chart');
  if (tab) tab.textContent = tr('상태 차트', 'State Chart');
  const bugLb = document.getElementById('sc-bug-lb');
  if (bugLb) bugLb.textContent = tr('버그 경로 강조', 'Highlight bug trace');
  refreshChartLegend(sc);
  const meta = document.getElementById('sc-meta');
  if (meta) meta.textContent = isEn() ? sc.name + ' · ' + sc.states.length + ' states · ' + sc.transitions.length + ' transitions' : sc.name + ' · 상태 ' + sc.states.length + ' · 전이 ' + sc.transitions.length;
  if (!document.getElementById('chartview')?.hidden) drawChart();
}

/** Puts the tab, its panel and the map's legend into the page when the data has a chart, and opens
 * the tab when the address asks for it (#chart). */
export function startChart(v0: string): void {
  const sc = chart(); if (!sc) return;
  const style = document.createElement('style'); style.id = 'chart-css'; style.textContent = CSS; document.head.appendChild(style);
  const tab = document.createElement('button');
  tab.type = 'button'; tab.setAttribute('role', 'tab'); tab.id = 'vt-chart'; tab.setAttribute('aria-selected', 'false'); tab.textContent = tr('상태 차트', 'State Chart');
  (document.querySelector('.viewtabs') as HTMLElement).appendChild(tab);
  tab.addEventListener('click', () => setView('chart'));
  const panel = document.createElement('div'); panel.id = 'chartview'; panel.hidden = true;
  panel.innerHTML = '<div class="toolbar"><label><input type="checkbox" id="sc-bug"' + (sc.bug ? '' : ' disabled') + '> <span id="sc-bug-lb"></span></label>' +
    '<span class="legend"><span class="lg"><i style="background:var(--k-dyn)"></i><span id="sc-lg-sel"></span></span>' + (sc.bug ? '<span class="lg"><i style="background:var(--d-del)"></i><span id="sc-lg-bug"></span></span>' : '') + '</span>' +
    '<span class="hnote" id="sc-meta"></span></div>' +
    '<div class="scwrap"><svg id="scsvg" role="img" aria-label="State Chart"></svg></div><div id="scinfo"></div>';
  (document.getElementById('graphview') as HTMLElement).after(panel);
  const lg = document.querySelector('#gleg-pop .legend');
  if (lg) {
    const item = document.createElement('span'); item.className = 'lg'; item.id = 'sc-lg'; item.hidden = true;
    item.innerHTML = '<i style="background:var(--k-dyn)"></i><span id="sc-lg-txt"></span><button type="button" id="sc-lg-clr"></button>';
    (item.querySelector('button') as HTMLElement).addEventListener('click', () => { setSel(null); setBugOn(false); markMap(); drawMarks(); });
    lg.appendChild(item);
  }
  refreshChartI18n();
  render(ChartPanel, document.getElementById('scinfo') as HTMLElement);
  const box = document.getElementById('sc-bug') as HTMLInputElement;
  box.addEventListener('change', () => { setBugOn(box.checked); drawMarks(); });
  const svg = document.getElementById('scsvg') as unknown as SVGSVGElement;
  const pick = (el: Element | null) => {
    const t = el && el.closest<SVGGElement>('.st'), s = el && el.closest<SVGGElement>('.ss');
    if (t) pickTransition(Number(t.dataset.t));
    else if (s) { setSelState(s.dataset.s || null); setSel(null); drawMarks(); }
  };
  svg.addEventListener('click', e => pick(e.target as Element));
  svg.addEventListener('keydown', e => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); pick(e.target as Element); } });
  mapHooks.push(markMap);
  viewHooks.push((v: View) => {
    tab.setAttribute('aria-selected', String(v === 'chart')); panel.hidden = v !== 'chart';
    box.checked = bugOn();
    if (v !== 'chart') return;
    (document.getElementById('chead') as HTMLElement).hidden = true;
    try { history.replaceState(null, '', '#chart'); } catch { /* file: pages in some browsers */ }
    requestAnimationFrame(drawChart);
  });
  // the fonts change the label widths
  if (document.fonts && document.fonts.ready) document.fonts.ready.then(() => { LAID = null; if (!panel.hidden) drawChart(); });
  if (v0 === 'chart') setView('chart');
}
