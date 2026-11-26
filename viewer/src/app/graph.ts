// The graph map: the engine picks what to draw (atlas_engine::Scene: a command's nearest 400
// functions, or the repository folded by crate) and lays it out (atlas-layout) with crates as
// regions, and the SVG is written by hand. Pan, zoom and the minimap work on the drawn SVG;
// selection only changes classes.
import { ENG, ctx, snap, cur, diff, inspected, view, gScope, gEmph, shortest, kinship, type Cmd } from './store';
import { dlabel, esc } from './text';

type Kind = 'cmd' | 'fn' | 'more' | 'crate' | 'group';
interface GNode { id: string; kind: Kind; c?: Cmd; ref: string; label: string; count: number; x: number; y: number; w: number; h: number }
interface Layout {
  nodes: GNode[]; clusters: { id: string; title: string; cr?: string; rects: [number, number, number, number][]; titles: [number, number][] }[];
  edges: { v: string; w: string; k: string; cond?: string; dd: string; n: number; pts: { x: number; y: number }[] }[];
  w: number; h: number; pos: Record<string, GNode>;
}

let vp = { x: 0, y: 0, k: 1 }, GL: Layout | null = null;
const LAYOUTS: Record<string, Layout> = {};
/** Functions a map draws before it cuts; "more" nodes raise it for their map. */
const LIMIT = 400, LIMITS: Record<string, number> = {};
/** Layouts belong to one snapshot: drop them when it changes (or when the fonts arrive). */
export function clearLayouts(): void { for (const k of Object.keys(LAYOUTS)) delete LAYOUTS[k]; for (const k of Object.keys(LIMITS)) delete LIMITS[k]; GL = null; }
/** Draws the next 400 functions of the current map. */
export function expandMap(): void {
  const key = gScope() === 'all' ? 'all' : cur();
  LIMITS[key] = (LIMITS[key] || LIMIT) + LIMIT; delete LAYOUTS[key]; renderGraph(true);
}
export const clearCachedLayouts = (): void => { for (const k of Object.keys(LAYOUTS)) delete LAYOUTS[k]; };

const $ = <T extends Element = HTMLElement>(s: string): T => document.querySelector(s) as T;
const KINDS = ['call', 'entry', 'mw', 'dyn', 'chan', 'net', 'up', 'down', 'dadd', 'ddel'];
const MONO = '500 12px "JetBrains Mono", ui-monospace, monospace', MONO_S = '500 10.5px "JetBrains Mono", ui-monospace, monospace';
const mctx = document.createElement('canvas').getContext('2d');
function tw(s: string, font?: string): number { if (!mctx) return s.length * 7.3; mctx.font = font || MONO; return mctx.measureText(s).width || s.length * 7.3; }

function buildLayout(key: string): Layout {
  const cached = LAYOUTS[key]; if (cached) return cached;
  const S = snap(), F = S.F, E = S.E, CR = ctx().CR, limit = LIMITS[key] || LIMIT, showD = key !== 'all';
  const sc = key === 'all' ? ENG.repoScene(S, limit) : ENG.scene(S, key, limit);
  const L: Layout = { nodes: [], clusters: [], edges: [], w: 0, h: 0, pos: {} };
  if (!sc) return L;
  const nodes: GNode[] = sc.nodes.map(n => {
    const base = { kind: n.kind, ref: n.ref, count: n.count, x: 0, y: 0 };
    switch (n.kind) {
      case 'cmd': { const c = S.CMD[n.ref]; return { ...base, id: 'cmd:' + n.ref, c, label: c.label, w: tw(c.verb, MONO_S) + tw(c.label) + 44, h: 34 }; }
      case 'fn': return { ...base, id: n.ref, label: F[n.ref].name, w: tw(F[n.ref].name) + (showD ? 50 : 30), h: 30 };
      case 'more': { const label = '+' + n.count.toLocaleString() + '개 더'; return { ...base, id: 'more:' + n.ref, label, w: tw(label) + 30, h: 30 }; }
      case 'crate': { const label = (CR[n.ref] || n.ref) + ' · 함수 ' + n.count.toLocaleString() + '개'; return { ...base, id: 'cr:' + n.ref, label, w: tw(label) + 30, h: 30 }; }
      default: { const label = n.ref + ' · 커맨드 ' + n.count.toLocaleString() + '개'; return { ...base, id: 'grp:' + n.ref, label, w: tw(label) + 30, h: 34 }; }
    }
  });
  const placed = ENG.layout(nodes.map((n, i) => [n.w, n.h, sc.nodes[i].rank, sc.nodes[i].region]), sc.edges.map(e => [e.from, e.to]), sc.regions.length);
  nodes.forEach((n, i) => { [n.x, n.y] = placed.nodes[i]; L.nodes.push(n); L.pos[n.id] = n; });
  sc.regions.forEach((r, i) => {
    const { rects, titles } = placed.regions[i]; if (!rects.length) return;
    const title = r.kind === 'cmd' ? '외부 커맨드' : r.kind === 'crates' ? 'crate (함수가 많아 crate 단위로 접음)' : CR[r.cr as string];
    L.clusters.push({ id: r.kind === 'cmd' ? 'cl:cmd' : r.kind === 'crates' ? 'cl:crates' : 'cl:' + r.cr, title, cr: r.cr || undefined, rects, titles });
  });
  sc.edges.forEach((e, i) => {
    const v = nodes[e.from].id, w = nodes[e.to].id, se = e.arc !== null ? E[v][e.arc] : null, p = placed.edges[i], pts: { x: number; y: number }[] = [];
    for (let j = 0; j < p.length; j += 2) pts.push({ x: p[j], y: p[j + 1] });
    L.edges.push({ v, w, k: se ? se.k : e.kind, cond: se ? se.cond : undefined, dd: se ? se.d || '' : '', n: e.count, pts });
  });
  L.w = placed.w; L.h = placed.h;
  return (LAYOUTS[key] = L);
}
const fx = (v: number): string => v.toFixed(1);
function pathD(p: { x: number; y: number }[]): string {
  let d = 'M' + fx(p[0].x) + ',' + fx(p[0].y);
  if (p.length === 2) return d + 'L' + fx(p[1].x) + ',' + fx(p[1].y);
  for (let i = 1; i < p.length - 1; i++) {
    const last = i === p.length - 2, ex = last ? p[i + 1].x : (p[i].x + p[i + 1].x) / 2, ey = last ? p[i + 1].y : (p[i].y + p[i + 1].y) / 2;
    d += 'Q' + fx(p[i].x) + ',' + fx(p[i].y) + ' ' + fx(ex) + ',' + fx(ey);
  }
  return d;
}
function nodeName(id: string): string {
  const S = snap(), n = GL && GL.pos[id];
  if (id.indexOf('cmd:') === 0) { const c = S.CMD[id.slice(4)]; return c.verb + ' ' + c.label; }
  return n && n.kind !== 'fn' ? n.label : S.F[id].name;
}
/** The add/mod/del mark on a node, only while a comparison is shown. */
function dmark(d: string | undefined, w: number): string {
  if (!diff() || !d) return '';
  const pw = 30;
  return '<g class="dm d-' + d + '" transform="translate(' + fx(w - pw + 8) + ',-8)"><rect width="' + pw + '" height="15" rx="4"/><text x="' + (pw / 2) + '" y="11" text-anchor="middle">' + dlabel(d) + '</text></g>';
}

/** Maps with more nodes than this change highlight without the fade. */
const FADE_LIMIT = 150;

export function renderGraph(keepVP: boolean): void {
  const svg = $('#gsvg');
  const S = snap(), F = S.F, CRI = ctx().CRI;
  const L = GL = buildLayout(gScope() === 'all' ? 'all' : cur()), sp = gScope() === 'cmd' ? shortest(cur()) : null;
  let s = '<defs>' + KINDS.map(k => '<marker id="ar-' + k + '" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0,1 L9,5 L0,9 z" class="mk-' + k + '"/></marker>').join('') + '</defs><g id="vp">';
  // a region is a band per layer, joined where consecutive bands overlap; each separate piece has a title
  for (const c of L.clusters) {
    s += '<g class="gcl' + (c.id === 'cl:cmd' ? ' gcl-cmd' : '') + '">' + c.rects.map(([rx, ry, rw, rh]) => '<rect class="area" x="' + fx(rx) + '" y="' + fx(ry) + '" width="' + fx(rw) + '" height="' + fx(rh) + '" rx="' + (rh > 20 ? 10 : 0) + '"/>').join('') +
      c.titles.map(([x, y]) => (c.cr ? '<rect x="' + fx(x + 12) + '" y="' + fx(y + 12) + '" width="8" height="8" rx="2" style="fill:var(--cr' + CRI[c.cr] + ')"/>' : '') +
        '<text x="' + fx(x + (c.cr ? 26 : 12)) + '" y="' + fx(y + 20) + '">' + esc(c.title) + '</text>').join('') + '</g>';
  }
  for (const e of L.edges) s += '<path class="ge k-' + e.k + (e.dd ? ' d-' + e.dd : '') + '" data-k="' + e.k + '" data-dd="' + e.dd + '" data-v="' + e.v + '" data-w="' + e.w + '" d="' + pathD(e.pts) + '" marker-end="url(#ar-' + (e.dd ? 'd' + e.dd : e.k) + ')"><title>' + esc(nodeName(e.v) + ' → ' + nodeName(e.w) + (e.cond ? ' ' + e.cond : '') + (e.n > 1 ? ' · 호출 ' + e.n.toLocaleString() + '개' : '')) + '</title></path>';
  for (const n of L.nodes) {
    const x = n.x - n.w / 2, y = n.y - n.h / 2, ty = n.h / 2 + 4;
    if (n.kind === 'cmd' && n.c) { const c = n.c;
      s += '<g class="gn cmdn' + (c.d ? ' d-' + c.d : '') + '" data-id="' + n.id + '" tabindex="0" role="button" transform="translate(' + fx(x) + ',' + fx(y) + ')"><title>' + esc(c.verb + ' ' + c.label + ' · ' + c.desc) + '</title>' +
        '<rect class="box" width="' + fx(n.w) + '" height="' + n.h + '" rx="17"/><text class="vb" x="14" y="' + ty + '">' + esc(c.verb) + '</text><text x="' + fx(24 + tw(c.verb, MONO_S)) + '" y="' + ty + '">' + esc(c.label) + '</text>' +
        '<g class="badge" style="display:none"><rect/><text/></g>' + dmark(c.d, n.w) + '</g>';
    } else if (n.kind !== 'fn') {
      const cls = n.kind === 'more' ? ' moren' : n.kind === 'crate' ? ' craten' : ' grpn', tip = n.kind === 'more' ? '이 crate에서 지도에 다 그리지 않은 함수 ' + n.count.toLocaleString() + '개. 누르면 400개 더 그립니다' : n.label;
      s += '<g class="gn' + cls + '" data-id="' + esc(n.id) + '" tabindex="0" role="button" transform="translate(' + fx(x) + ',' + fx(y) + ')"><title>' + esc(tip) + '</title>' +
        '<rect class="box" width="' + fx(n.w) + '" height="' + n.h + '" rx="7"/>' + (n.kind === 'crate' ? '<rect x="5" y="7" width="3" height="' + (n.h - 14) + '" rx="1.5" style="fill:var(--cr' + CRI[n.ref] + ')"/>' : '') +
        '<text x="16" y="' + ty + '">' + esc(n.label) + '</text></g>';
    } else { const f = F[n.id], st = sp && sp.get(n.id);
      s += '<g class="gn' + (f.d ? ' d-' + f.d : '') + '" data-id="' + n.id + '" tabindex="0" role="button" transform="translate(' + fx(x) + ',' + fx(y) + ')"><title>' + esc(f.name + ' · ' + f.sum) + '</title>' +
        '<rect class="box" width="' + fx(n.w) + '" height="' + n.h + '" rx="7"/><rect x="5" y="7" width="3" height="' + (n.h - 14) + '" rx="1.5" style="fill:var(--cr' + CRI[f.cr] + ')"/>' +
        (sp ? '<text class="dn" x="16" y="' + ty + '">' + (st ? st.d : '–') + '</text>' : '') + '<text x="' + (sp ? 36 : 16) + '" y="' + ty + '">' + esc(f.name) + '</text>' + dmark(f.d, n.w) + '</g>';
    }
  }
  svg.innerHTML = s + '</g>';
  // fading hundreds of nodes at once keeps the browser redrawing the map for the whole fade
  svg.classList.toggle('many', Object.keys(L.pos).length > FADE_LIMIT);
  renderMini();
  if (keepVP) setVP(); else initialView();
  applyHighlight();
}

/** Called after every highlight pass over the drawn map (the state chart marks its functions). */
export const mapHooks: (() => void)[] = [];

/** Marks the selected function, what leads to it (up) and what it calls on (down). */
export function applyHighlight(): void {
  if (!GL || view() !== 'graph') return;
  const svg = $('#gsvg'), S = inspected(), has = !!(S && GL.pos[S]), on = gEmph() && has, fwd: Record<string, string[]> = {}, rev: Record<string, string[]> = {};
  for (const e of GL.edges) { (fwd[e.v] = fwd[e.v] || []).push(e.w); (rev[e.w] = rev[e.w] || []).push(e.v); }
  const walk = (st: string, adj: Record<string, string[]>) => { const seen = new Set<string>(), q = [st]; while (q.length) { const u = q.pop() as string; for (const v of adj[u] || []) if (!seen.has(v)) { seen.add(v); q.push(v); } } seen.delete(st); return seen; };
  const up = has && S ? walk(S, rev) : new Set<string>(), down = has && S ? walk(S, fwd) : new Set<string>();
  // each command's distance to the selected function, from one backward search
  const kin = new Map(has && S ? kinship(S).map(k => [k.c.id, k]) : []);
  // only what changed is written: a rewritten attribute makes the browser redo the whole map
  const set = (el: Element, k: string, v: string) => { if (el.getAttribute(k) !== v) el.setAttribute(k, v); };
  svg.querySelectorAll<SVGGElement>('.gn').forEach(g => {
    const id = g.dataset.id as string, isUp = on && up.has(id), isDown = on && !isUp && down.has(id);
    g.classList.toggle('sel', id === S); g.classList.toggle('up', isUp); g.classList.toggle('down', isDown);
    g.classList.toggle('dim', on && id !== S && !isUp && !isDown); g.classList.toggle('cur', id === 'cmd:' + cur());
    const b = g.querySelector<SVGGElement>('.badge'); if (!b) return;
    const k = kin.get(id.slice(4));
    if (!k) { if (b.style.display !== 'none') b.style.display = 'none'; return; }
    const label = k.d + '촌' + (k.ind ? ' · 간접' : '');
    b.classList.toggle('ind', !!k.ind); if (b.style.display) b.style.display = '';
    const t = b.querySelector('text') as SVGTextElement;
    if (t.textContent === label) return;
    const w = tw(label, '600 11px "IBM Plex Sans KR", sans-serif') + 16;
    const bx = +((g.querySelector('.box') as SVGElement).getAttribute('width') as string) - w + 8, r = b.querySelector('rect') as SVGRectElement;
    set(r, 'x', fx(bx)); set(r, 'y', '-12'); set(r, 'width', fx(w)); set(r, 'height', '20'); set(r, 'rx', '10');
    set(t, 'x', fx(bx + w / 2)); set(t, 'y', '2'); t.textContent = label;
  });
  svg.querySelectorAll<SVGPathElement>('.ge').forEach(p => {
    const v = p.dataset.v as string, w = p.dataset.w as string, isUp = on && up.has(v) && (up.has(w) || w === S), isDown = on && !isUp && (v === S || down.has(v)) && down.has(w);
    p.classList.toggle('up', isUp); p.classList.toggle('down', isDown); p.classList.toggle('dim', on && !isUp && !isDown);
    set(p, 'marker-end', 'url(#ar-' + (isUp ? 'up' : isDown ? 'down' : p.dataset.dd ? 'd' + p.dataset.dd : p.dataset.k) + ')');
  });
  $('#gmini').querySelectorAll('.mini-n').forEach(n => { const id = (n as SVGElement).dataset.id as string; set(n, 'class', 'mini-n' + (id === S ? ' sel' : on && up.has(id) ? ' up' : on && down.has(id) ? ' down' : '')); });
  for (const h of mapHooks) h();
}
function renderMini(): void {
  const m = $('#gmini'); if (!GL) { m.innerHTML = ''; return; }
  m.setAttribute('viewBox', '0 0 ' + fx(GL.w) + ' ' + fx(GL.h)); m.setAttribute('preserveAspectRatio', 'xMidYMid meet');
  let s = '';
  for (const c of GL.clusters) for (const [rx, ry, rw, rh] of c.rects) s += '<rect class="mini-cl" x="' + fx(rx) + '" y="' + fx(ry) + '" width="' + fx(rw) + '" height="' + fx(rh) + '"/>';
  for (const n of GL.nodes) s += '<rect class="mini-n" data-id="' + n.id + '" x="' + fx(n.x - n.w / 2) + '" y="' + fx(n.y - n.h / 2) + '" width="' + fx(n.w) + '" height="' + n.h + '" rx="6"/>';
  m.innerHTML = s + '<rect class="mini-vp" id="minivp"/>';
}
function updateMiniVP(): void {
  const r = $('#gsvg').getBoundingClientRect(), v = document.getElementById('minivp'); if (!v || !r.width) return;
  v.setAttribute('x', fx(-vp.x / vp.k)); v.setAttribute('y', fx(-vp.y / vp.k)); v.setAttribute('width', fx(r.width / vp.k)); v.setAttribute('height', fx(r.height / vp.k));
}
function centerOn(gx: number, gy: number, k: number): void { const r = $('#gsvg').getBoundingClientRect(); vp = { k, x: r.width / 2 - gx * k, y: r.height / 2 - gy * k }; setVP(); }
function initialView(): void {
  fit(); if (!GL || vp.k >= 0.75) return;
  const id = inspected(), S = id && GL.pos[id];
  if (!id || !S) { const c = GL.nodes.find(x => x.kind === 'cmd'); if (c) centerOn(c.x, c.y, 0.85); return; }
  // frame the selected function together with every caller chain back to the command
  const rev: Record<string, string[]> = {}; for (const e of GL.edges) (rev[e.w] = rev[e.w] || []).push(e.v);
  const seen = new Set([id]), q = [id];
  while (q.length) { const u = q.pop() as string; for (const v of rev[u] || []) if (!seen.has(v)) { seen.add(v); q.push(v); } }
  let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
  for (const s of seen) { const n = GL.pos[s]; x0 = Math.min(x0, n.x - n.w / 2); x1 = Math.max(x1, n.x + n.w / 2); y0 = Math.min(y0, n.y - n.h / 2); y1 = Math.max(y1, n.y + n.h / 2); }
  const r = $('#gsvg').getBoundingClientRect();
  const kf = 0.9 * Math.min(r.width / (x1 - x0 + 40), r.height / (y1 - y0 + 40));
  if (kf >= 0.7) { centerOn((x0 + x1) / 2, (y0 + y1) / 2, Math.min(1, kf)); return; }
  // the chain does not fit: keep the selected function in view, low enough to show its nearest callers
  centerOn(S.x, S.y - r.height * 0.12 / 0.85, 0.85);
}
function setVP(): void { const g = document.getElementById('vp'); if (g) g.setAttribute('transform', 'translate(' + fx(vp.x) + ',' + fx(vp.y) + ') scale(' + vp.k.toFixed(4) + ')'); updateMiniVP(); }
export function fit(): void {
  if (!GL) return; const r = $('#gsvg').getBoundingClientRect(); if (!r.width) return;
  const k = Math.min(r.width / GL.w, r.height / GL.h, 1.15);
  vp = { k, x: (r.width - GL.w * k) / 2, y: (r.height - GL.h * k) / 2 }; setVP();
}
export function zoomAt(f: number, px: number, py: number): void { const k = Math.min(3, Math.max(0.12, vp.k * f)); vp.x = px - (px - vp.x) * (k / vp.k); vp.y = py - (py - vp.y) * (k / vp.k); vp.k = k; setVP(); }
export function focusSel(): void { const id = inspected(), n = GL && id && GL.pos[id]; if (n) centerOn(n.x, n.y, Math.max(vp.k, 0.85)); }
export function zoomCenter(f: number): void { const r = $('#gsvg').getBoundingClientRect(); zoomAt(f, r.width / 2, r.height / 2); }

/** Pointer and key handling on the map and the minimap. `pick` gets a node id (`cmd:<id>` for commands). */
export function bindGraph(pick: (id: string) => void): void {
  const m = $<SVGSVGElement>('#gmini'); let drag = false;
  const go = (e: PointerEvent) => { const pt = m.createSVGPoint(); pt.x = e.clientX; pt.y = e.clientY; const ctm = m.getScreenCTM(); if (!ctm) return; const p = pt.matrixTransform(ctm.inverse()); centerOn(p.x, p.y, vp.k); };
  m.addEventListener('pointerdown', e => { drag = true; try { m.setPointerCapture(e.pointerId); } catch { /* the pointer is gone */ } go(e); });
  m.addEventListener('pointermove', e => { if (drag) go(e); });
  m.addEventListener('pointerup', () => { drag = false; });
  m.addEventListener('pointercancel', () => { drag = false; });

  const svg = $<SVGSVGElement>('#gsvg');
  let dn: { x: number; y: number; vx: number; vy: number; node: SVGElement | null; moved: boolean; pid: number } | null = null;
  svg.addEventListener('pointerdown', e => { if (e.button !== 0) return; dn = { x: e.clientX, y: e.clientY, vx: vp.x, vy: vp.y, node: (e.target as Element).closest('.gn'), moved: false, pid: e.pointerId }; });
  svg.addEventListener('pointermove', e => {
    if (!dn) return; const dx = e.clientX - dn.x, dy = e.clientY - dn.y;
    if (!dn.moved && Math.hypot(dx, dy) > 4) { dn.moved = true; try { svg.setPointerCapture(dn.pid); } catch { /* the pointer is gone */ } svg.classList.add('dragging'); }
    if (dn.moved) { vp.x = dn.vx + dx; vp.y = dn.vy + dy; setVP(); }
  });
  svg.addEventListener('pointerup', () => { if (dn && !dn.moved && dn.node) pick(dn.node.dataset.id as string); svg.classList.remove('dragging'); dn = null; });
  svg.addEventListener('pointercancel', () => { svg.classList.remove('dragging'); dn = null; });
  svg.addEventListener('wheel', e => { e.preventDefault(); const r = svg.getBoundingClientRect(); zoomAt(Math.exp(-e.deltaY * 0.0015), e.clientX - r.left, e.clientY - r.top); }, { passive: false });
  svg.addEventListener('keydown', e => { const n = (e.target as Element).closest && (e.target as Element).closest<SVGElement>('.gn'); if (n && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); pick(n.dataset.id as string); } });
}
