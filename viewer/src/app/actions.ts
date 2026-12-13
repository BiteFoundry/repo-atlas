// What the viewer does when something is chosen. Signals carry the state to the Solid panels; the
// tree and the graph are redrawn here, in the order the screen has always used.
import { batch } from 'solid-js';
import {
  ENG, ctx, snap, setSnap, setDiff, cur, setCur, inspected, setInspected, view, setViewSignal, gScope, setGScope,
  diffOn, setDiffOn, hb, setHb, hh, setHh, setResults, setResultsOpen, shortest, pathTo, nearestCmd, type View,
  type Diff, type Helper, type Snap,
} from './store';
import { renderTree, openPath, markSelected, setDepth } from './tree';
import { renderGraph, applyHighlight, clearLayouts, expandMap, focusSel } from './graph';
import { tr } from './i18n';

const $ = (s: string): HTMLElement => document.querySelector(s) as HTMLElement;

export function inspect(id: string): void {
  setInspected(id);
  applyHighlight();
}

export function selectCmd(id: string, keep = false): void {
  if (!snap().CMD[id]) return;
  setCur(id);
  renderTree();
  if (view() === 'graph') renderGraph(gScope() === 'all');
  if (!keep) { const i = inspected(), target = i && shortest(id).has(i) ? i : snap().CMD[id].root; reveal(id, target, false); }
}

/** Shows `id` under command `cmdId`: the tree opened along the shortest path, the function inspected. */
export function reveal(cmdId: string, id: string, flash: boolean): void {
  if (cmdId !== cur()) selectCmd(cmdId, true);
  const p = pathTo(cmdId, id); if (!p) { inspect(id); return; }
  openPath(p.map(s => s.id), flash);
  inspect(id);
}

export const focusIfGraph = (): void => { if (view() === 'graph') focusSel(); };

/** A function link: under the current command when it reaches it, else under the nearest command. */
export function inspectLink(id: string): void {
  if (cur() && shortest(cur()).has(id)) reveal(cur(), id, true);
  else { const n = nearestCmd(id); if (n) reveal(n.c.id, id, true); else inspect(id); }
  focusIfGraph();
}

export function runSearch(q: string): void {
  const rows = ENG.search(snap(), q).map(({ f, s }) => ({ f, s, n: nearestCmd(f.id) }));
  ($('#q') as HTMLInputElement).value = q;
  setResults({ q, rows });
  setResultsOpen(true);
}
export function revealFromSearch(id: string): void {
  const n = nearestCmd(id); setResultsOpen(false);
  if (n) reveal(n.c.id, id, true); else inspect(id);
  focusIfGraph();
}

function setScope(scope: 'cmd' | 'all'): void {
  setGScope(scope);
  $('#gs-cmd').setAttribute('aria-pressed', String(scope === 'cmd'));
  $('#gs-all').setAttribute('aria-pressed', String(scope === 'all'));
}

/** Called at the end of every setView (the state chart tab keeps its own tab and panel). */
export const viewHooks: ((v: View) => void)[] = [];

export function setView(v: View, scope?: 'cmd' | 'all'): void {
  setViewSignal(v);
  if (scope) setScope(snap().CMDS.length ? scope : 'all');
  const s = gScope();
  $('#vt-tree').setAttribute('aria-selected', String(v === 'tree')); $('#vt-graph').setAttribute('aria-selected', String(v === 'graph')); $('#vt-impact').setAttribute('aria-selected', String(v === 'impact'));
  $('#treeview').hidden = v !== 'tree'; $('#graphview').hidden = v !== 'graph'; $('#impactview').hidden = v !== 'impact'; $('#chead').hidden = v === 'impact'; $('#chead').classList.toggle('compact', v === 'graph');
  try { history.replaceState(null, '', '#' + (v === 'tree' ? 'tree' : v === 'impact' ? 'impact' : s === 'all' ? 'graph-all' : 'graph')); } catch { /* file: pages in some browsers */ }
  if (v === 'graph') requestAnimationFrame(() => renderGraph(false)); else if (v === 'tree') markSelected(inspected());
  for (const h of viewHooks) h(v);
}

export const chooseDepth = (d: number): void => setDepth(d, inspected());

export function graphPick(id: string): void {
  if (id.indexOf('cmd:') === 0) return selectCmd(id.slice(4));
  if (id.indexOf('more:') === 0) return expandMap();
  if (id.indexOf('cr:') === 0 || id.indexOf('grp:') === 0) return;
  if (cur() && shortest(cur()).has(id)) reveal(cur(), id, false); else inspect(id);
}

/** The snapshot for the current history choice: the merged comparison, or one commit. */
function loadSnapshot() {
  const { atlas } = ctx();
  const d = diffOn() ? atlas.diff(hb(), hh()) : null;
  return { d, s: d ? d.U : atlas.snapshot(hh()) };
}

/** Everything after the history choice changed. With `focusChange`, jumps to the first change. */
export function refreshAll(focusChange: boolean): void {
  const { d, s } = loadSnapshot();
  clearLayouts(); // the drawn layout belongs to the previous snapshot and may name commands that no longer exist
  let c = s.CMD[cur()] ? cur() : (s.CMDS[0]?.id ?? '');
  const i = inspected();
  let target = i && s.F[i] ? i : null;
  if (focusChange && d) { const first = d.impact.find(x => x.kind !== 'new') || d.impact[0];
    if (first) { c = first.c.id; target = first.via; } }
  if (!target || !s.F[target]) target = s.CMD[c]?.root ?? Object.keys(s.F)[0] ?? '';
  batch(() => { setSnap(s); setDiff(d); setCur(c); setInspected(target); if (!c) setScope('all'); });
  renderTree();
  if (c && shortest(c).has(target)) reveal(c, target, false); else if (target) inspect(target);
  if (view() === 'graph') renderGraph(false);
}

/** First load: the snapshot the history choice names, before any panel is drawn. A comparison is
 * made by the helper when there is one (the same answer the page's engine gives), while the page
 * makes the merged snapshot and `warm` asks what the first screen will show of it. */
export async function loadFirst(help: Helper | null, warm: (s: Snap) => void): Promise<void> {
  const { atlas } = ctx();
  let d: Diff | null = null, s: Snap;
  if (diffOn()) {
    const made = help ? help.diff(hb(), hh()).catch(() => undefined) : undefined;
    s = atlas.merged(hb(), hh());
    warm(s);
    d = atlas.diff(hb(), hh(), { json: await made, U: s });
  } else {
    s = atlas.snapshot(hh());
    warm(s);
  }
  if (help) help.close();
  batch(() => { setSnap(s); setDiff(d); setCur(s.CMD[cur()] ? cur() : (s.CMDS[0]?.id ?? '')); });
}

export function chooseCommit(i: number): void {
  batch(() => { if (i === 0) { setDiffOn(false); setHh(0); } else { setDiffOn(true); setHb(i - 1); setHh(i); } });
  refreshAll(true);
}
export function toggleDiff(): void {
  batch(() => {
    setDiffOn(!diffOn());
    if (diffOn() && hh() === 0) setHh(1);
    if (diffOn() && hb() >= hh()) setHb(hh() - 1);
  });
  refreshAll(diffOn());
}
export function chooseBase(v: number): void { batch(() => { setHb(v); if (hb() >= hh()) setHh(hb() + 1); }); refreshAll(true); }
export function chooseHead(v: number): void { batch(() => { setHh(v); if (hb() >= hh()) setHb(hh() - 1); }); refreshAll(true); }

export function revealImpact(cmdId: string, id: string): void { reveal(cmdId, id, false); setView('graph', 'cmd'); }

export function copyCommand(btn: HTMLElement): void {
  const pre = $('#ncmd'), txt = pre.textContent || '', sel = () => { getSelection()?.selectAllChildren(pre); };
  try { navigator.clipboard.writeText(txt).then(() => { btn.textContent = tr('복사됨', 'Copied'); setTimeout(() => { btn.textContent = tr('복사', 'Copy'); }, 1400); }, sel); } catch { sel(); }
}
