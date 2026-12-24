// The graph map: the engine picks what to draw (atlas_engine::Scene: a command's nearest 400
// functions, or the repository folded by crate) and lays it out (atlas-layout) with crates as
// regions, and the SVG is written by hand. Pan, zoom and the minimap work on the drawn SVG;
// selection only changes classes. A large map is painted on a canvas instead (mapcanvas.ts), under
// an SVG that keeps only its nodes, unpainted, for the pointer and the keyboard.
import { ENG, ctx, snap, cur, diff, inspected, view, gScope, gEmph, shortest, kinship, type Cmd, type Kin, type Reach } from './store';
import { cFamily, dlabel, esc, shortName, unit } from './text';
import { isEn, tr } from './i18n';
import { MapCanvas, TEXT, VERB, DIST, type CvBadge, type CvLooks, type CvMap, type CvNode } from './mapcanvas';

type Kind = 'cmd' | 'fn' | 'more' | 'crate' | 'group';
interface GNode { id: string; kind: Kind; c?: Cmd; ref: string; label: string; count: number; x: number; y: number; w: number; h: number; lib?: boolean }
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
export function clearLayouts(): void { for (const k of Object.keys(LAYOUTS)) delete LAYOUTS[k]; for (const k of Object.keys(LIMITS)) delete LIMITS[k]; GL = null; TW.clear(); }
/** Draws the next 400 functions of the current map. */
export function expandMap(): void {
  const key = gScope() === 'all' ? 'all' : cur();
  LIMITS[key] = (LIMITS[key] || LIMIT) + LIMIT; delete LAYOUTS[key]; renderGraph(true);
}
export const clearCachedLayouts = (): void => { for (const k of Object.keys(LAYOUTS)) delete LAYOUTS[k]; TW.clear(); };

const $ = <T extends Element = HTMLElement>(s: string): T => document.querySelector(s) as T;
const MONO = '500 12px "JetBrains Mono", ui-monospace, monospace', MONO_S = '500 10.5px "JetBrains Mono", ui-monospace, monospace';
const mctx = document.createElement('canvas').getContext('2d');
/** Text widths, kept: setting a canvas font is slow in WebKit, and the badges ask on every click. */
const TW = new Map<string, number>();
function tw(s: string, font?: string): number {
  const f = font || MONO, key = f + '\n' + s, got = TW.get(key); if (got !== undefined) return got;
  if (!mctx) return s.length * 7.3;
  if (mctx.font !== f) mctx.font = f;
  const w = mctx.measureText(s).width || s.length * 7.3; TW.set(key, w); return w;
}

/** A function node's label: the name, or for a long C or C++ name one cut to NAME_MAX pixels
 * (the tooltip keeps it whole). */
const NAME_MAX = 360;
const fnLabel = (name: string): string => cFamily() ? shortName(name, s => tw(s) <= NAME_MAX) : name;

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
      case 'fn': { const label = fnLabel(F[n.ref].name); return { ...base, id: n.ref, label, w: tw(label) + (showD ? 50 : 30), h: 30 }; }
      case 'more': { const label = '+' + n.count.toLocaleString() + tr('개 더', ' more'); return { ...base, id: 'more:' + n.ref, label, w: tw(label) + 30, h: 30 }; }
      case 'crate': { const label = (CR[n.ref] || n.ref) + ' · ' + (isEn() ? n.count.toLocaleString() + ' fns' : '함수 ' + n.count.toLocaleString() + '개'); return { ...base, id: 'cr:' + n.ref, label, w: tw(label) + 30, h: 30 }; }
      default: { const label = n.ref + ' · ' + (isEn() ? n.count.toLocaleString() + ' cmds' : '커맨드 ' + n.count.toLocaleString() + '개'); return { ...base, id: 'grp:' + n.ref, label, w: tw(label) + 30, h: 34 }; }
    }
  });
  // functions library code calls (libTrait) that no command reaches look apart (only the whole map draws them)
  const marked = nodes.filter(n => n.kind === 'fn' && F[n.ref].lt);
  if (marked.length) ENG.reachedOf(S, marked.map(n => n.ref)).forEach((r, i) => { if (r === 'library') marked[i].lib = true; });
  const placed = ENG.layout(nodes.map((n, i) => [n.w, n.h, sc.nodes[i].rank, sc.nodes[i].region]), sc.edges.map(e => [e.from, e.to]), sc.regions.length);
  nodes.forEach((n, i) => { [n.x, n.y] = placed.nodes[i]; L.nodes.push(n); L.pos[n.id] = n; });
  sc.regions.forEach((r, i) => {
    const { rects, titles } = placed.regions[i]; if (!rects.length) return;
    const title = r.kind === 'cmd' ? tr('외부 커맨드', 'External Commands') : r.kind === 'crates' ? (isEn() ? unit() + 's (folded by ' + unit() + ')' : unit() + ' (함수가 많아 ' + unit() + ' 단위로 접음)') : CR[r.cr as string];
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
  return '<g class="dm d-' + d + '" transform="translate(' + fx(w - pw + 8) + ',-8)"><rect width="' + pw + '" height="15" rx="0"/><text x="' + (pw / 2) + '" y="11" text-anchor="middle">' + dlabel(d) + '</text></g>';
}

/** Maps with more nodes than this change highlight without the fade. */
const FADE_LIMIT = 150;
/** Maps with more nodes or edges than these are painted on the canvas. The SVG costs grow with
 * its elements: on WebKitGTK without a GPU, painting a 400-function map took 85-130ms per click. */
const CANVAS_NODES = 250, CANVAS_EDGES = 800;

// Arrowheads are paths of their own rather than SVG markers: the browser paints a path with a
// marker again at about twice the cost, and a click restyles most edges of a large map at once.
// The shape and size are the marker's (viewBox 0 0 10 10, tip at 9,5, 7 units at stroke width 1:
// a tip 6.3 stroke widths long and 5.6 wide), turned along the end of the drawn (rounded) path.
// A small map gives each edge its arrowhead, which fades with it; a large one (no fades) draws them
// as a few paths, one per look, so that a click restyles only the edges (arrowLayers).
interface Head { x: number; y: number; ux: number; uy: number; k: string; dd: string; cls: string; sz: Record<string, string>; pp?: Record<string, Path2D> }
/** Edge highlight states, and the stroke widths the template gives each (.ge rules). */
const E_NONE = 0, E_UP = 1, E_DOWN = 2, E_DIM = 3;
function strokeW(h: Head, st: number): number {
  return h.dd === 'add' ? 2.2 : h.dd === 'del' ? 1.6 : st === E_UP ? 2.4 : st === E_DOWN ? 1.8 : h.k === 'chan' || h.k === 'spawn' || h.k === 'net' ? 1.6 : 1.3;
}
const f2 = (v: number): string => v.toFixed(2);
function headD(h: Head, sw: number): string {
  const bx = h.x - 6.3 * sw * h.ux, by = h.y - 6.3 * sw * h.uy, nx = -2.8 * sw * h.uy, ny = 2.8 * sw * h.ux;
  return 'M' + f2(bx + nx) + ',' + f2(by + ny) + 'L' + f2(h.x) + ',' + f2(h.y) + 'L' + f2(bx - nx) + ',' + f2(by - ny) + 'Z';
}
function headOf(p: { x: number; y: number }[], k: string, dd: string): Head {
  // the marker's direction: the last segment's control point (or start) to its end, as drawn
  const r = (v: number) => +fx(v), x = r(p[p.length - 1].x), y = r(p[p.length - 1].y);
  let dx = 0, dy = 0;
  for (let i = p.length - 2; i >= 0 && !dx && !dy; i--) { dx = x - r(p[i].x); dy = y - r(p[i].y); }
  const l = Math.hypot(dx, dy), cls = 'ge k-' + k + (dd ? ' d-' + dd : '');
  return l ? { x, y, ux: dx / l, uy: dy / l, k, dd, cls, sz: {} } : { x, y, ux: 1, uy: 0, k, dd, cls, sz: {} };
}
const arrow = (h: Head, sw: number): string => h.sz[sw] || (h.sz[sw] = headD(h, sw));
const arrowPath = (h: Head, sw: number): Path2D => { const pp = h.pp || (h.pp = {}); return pp[sw] || (pp[sw] = new Path2D(arrow(h, sw))); };
/** For a large map: a layer number for each arrowhead such that no two of one layer can overlap
 * (a circle around the largest arrowhead, at stroke width 2.4). Each look's arrowheads are drawn
 * as one path per layer, so faded arrowheads that overlap still darken each other as before. */
function arrowLayers(hd: Head[]): number[] {
  const half = 3.15 * 2.4, cell = 2 * Math.hypot(half, 2.8 * 2.4), grid = new Map<string, number[]>(), out: number[] = [];
  const cx = hd.map(h => h.x - h.ux * half), cy = hd.map(h => h.y - h.uy * half);
  hd.forEach((_, i) => {
    const gx = Math.floor(cx[i] / cell), gy = Math.floor(cy[i] / cell), used = new Set<number>();
    for (let a = -1; a <= 1; a++) for (let b = -1; b <= 1; b++) for (const j of grid.get((gx + a) + ',' + (gy + b)) || []) if (Math.hypot(cx[i] - cx[j], cy[i] - cy[j]) < cell) used.add(out[j]);
    let l = 0; while (used.has(l)) l++;
    out.push(l);
    const key = gx + ',' + gy, cellList = grid.get(key); if (cellList) cellList.push(i); else grid.set(key, [i]);
  });
  return out;
}
/** An edge's classes in each state; its own arrowhead follows them in the template (.ge.up + .ah). */
const E_CLASS = ['', ' up', ' down', ' dim'];
/** An arrowhead's colour in each state (.mk-*), and the order the looks are drawn in: faded first,
 * the highlighted paths last. */
const headColor = (h: Head, st: number): string => (st === E_UP ? 'up' : st === E_DOWN ? 'down' : h.dd ? 'd' + h.dd : h.k);
const E_ORDER = [1, 3, 2, 0];

/** The drawn map's elements in layout order, and the highlight each was last given: a click
 * writes only what changed. */
interface Drawn {
  nodes: SVGGElement[]; edges: SVGPathElement[]; hd: Head[]; mini: SVGElement[]; badges: [number, SVGGElement][]; ns: number[]; es: number[]; ms: string[];
  /** a small map's arrowhead for each edge */
  heads: SVGPathElement[];
  /** a large map's arrowhead paths: their group, each edge's layer, and the looks and paths drawn */
  ahs: SVGGElement | null; lay: number[]; looks: string; ad: string[];
  /** a map painted on the canvas: what it draws, each command's badge, and whether it is faded */
  cv: CvMap | null; bl: (CvBadge | null)[]; on: boolean;
  /** a canvas map's node classes other than the highlight (sel, up, down, dim): kept from the
   * SVG nodes, and read again when something else changes them (the state chart's marks) */
  base: string[];
}
let DR: Drawn | null = null;
const N_SEL = 1, N_UP = 2, N_DOWN = 4, N_DIM = 8, N_CUR = 16, NFLAGS: [number, string][] = [[N_SEL, 'sel'], [N_UP, 'up'], [N_DOWN, 'down'], [N_DIM, 'dim'], [N_CUR, 'cur']];

/** What the canvas draws for a node: the same parts, at the same places, as its SVG below. */
function cvNode(n: GNode, x: number, y: number, ty: number, CRI: Record<string, number>, sp: ReturnType<typeof shortest> | null): CvNode {
  const S = snap(), base = { x, y, w: +fx(n.w), h: n.h, rx: 2, bar: null as string | null, texts: [] as [string, number, number, number][], dm: null as string | null, dmLabel: '' };
  const mark = (d: string | undefined) => { if (diff() && d) { base.dm = d; base.dmLabel = dlabel(d); } };
  if (n.kind === 'cmd' && n.c) { const c = n.c; base.rx = 2; base.texts.push([c.verb, 14, ty, VERB], [c.label, +fx(24 + tw(c.verb, MONO_S)), ty, TEXT]); mark(c.d); }
  else if (n.kind !== 'fn') { if (n.kind === 'crate') base.bar = '--cr' + CRI[n.ref]; base.texts.push([n.label, 16, ty, TEXT]); }
  else { const f = S.F[n.id], st = sp && sp.get(n.id); base.bar = '--cr' + CRI[f.cr]; if (sp) base.texts.push([st ? String(st.d) : '–', 16, ty, DIST]); base.texts.push([n.label, sp ? 36 : 16, ty, TEXT]); mark(f.d); }
  return base;
}
let PAINTER: MapCanvas | null = null;
const painter = (): MapCanvas => PAINTER || (PAINTER = new MapCanvas($('#gcv') as HTMLCanvasElement, $('.gwrap')));
/** The canvas covers the map's box (inside its border), as the SVG does. */
function sizeCanvas(): boolean { const w = $('.gwrap') as HTMLElement; return painter().resize(w.clientWidth, w.clientHeight); }
const FLAG_CLASSES = new Set(['sel', 'up', 'down', 'dim']);
const baseClass = (g: Element): string => (g.getAttribute('class') || '').split(' ').filter(t => !FLAG_CLASSES.has(t)).join(' ');
/** A node's classes with its highlight flags, as the SVG map gives them. */
function nodeClass(base: string, fl: number): string { let s = base; for (const [bit, c] of NFLAGS) if (bit !== N_CUR && fl & bit) s += ' ' + c; return s; }
/** Class changes on the SVG nodes, from the highlight and from elsewhere (the state chart's marks). */
let MO: MutationObserver | null = null;
/** Takes up those changes into a canvas map's base classes; true when any changed. */
function syncBase(recs: MutationRecord[]): boolean {
  const R = DR; if (!R || !R.cv) return false;
  let changed = false;
  for (const r of recs) {
    const g = r.target as SVGGElement; if (!g.classList.contains('gn')) continue;
    const i = R.nodes.indexOf(g); if (i < 0) continue;
    const b = baseClass(g); if (b !== R.base[i]) { R.base[i] = b; changed = true; }
  }
  return changed;
}
/** Paints a canvas map as the highlight left it. */
function paint(): void {
  paintAsked = false;
  const R = DR; if (!R || !R.cv || view() !== 'graph') return;
  if (MO) syncBase(MO.takeRecords());
  const dim = R.on, eBase = dim ? E_DIM : E_NONE, nOff = dim ? N_DIM : 0;
  const looks: CvLooks = {
    dim,
    node: (i, b) => nodeClass(R.base[i], b ? nOff : R.ns[i]),
    edge: (i, b) => R.hd[i].cls + E_CLASS[b ? eBase : R.es[i]],
    head: (i, b) => { const h = R.hd[i], st = b ? eBase : R.es[i]; return [arrowPath(h, strokeW(h, st)), 'ah mk-' + headColor(h, st) + (st === E_DIM ? ' dim' : '')]; },
    nodeOff: i => (R.ns[i] & (N_SEL | N_UP | N_DOWN | N_DIM)) !== nOff,
    edgeOff: i => R.es[i] !== eBase,
    badge: i => R.bl[i],
  };
  // drawn at the transform the SVG is given, rounded the same way
  painter().draw({ x: +fx(vp.x), y: +fx(vp.y), k: +vp.k.toFixed(4) }, looks, R.base.join('|'));
}
let paintAsked = false;
/** A paint in the next frame (the view moved, the size or the theme changed). */
function askPaint(): void { if (!DR || !DR.cv || paintAsked) return; paintAsked = true; requestAnimationFrame(() => { if (paintAsked) paint(); }); }

function renderClusters(L: Layout, cvm: CvMap | null): string {
  const { CRI } = ctx();
  let s = '';
  // a region is a band per layer, joined where consecutive bands overlap; each separate piece has a title
  if (cvm) for (const c of L.clusters) cvm.clusters.push({ cls: 'gcl' + (c.id === 'cl:cmd' ? ' gcl-cmd' : ''), rects: c.rects, titles: c.titles, title: c.title, bar: c.cr ? '--cr' + CRI[c.cr] : null });
  else for (const c of L.clusters) {
    s += '<g class="gcl' + (c.id === 'cl:cmd' ? ' gcl-cmd' : '') + '">' + c.rects.map(([rx, ry, rw, rh]) => '<rect class="area" x="' + fx(rx) + '" y="' + fx(ry) + '" width="' + fx(rw) + '" height="' + fx(rh) + '" rx="0"/>').join('') +
      c.titles.map(([x, y]) => (c.cr ? '<rect x="' + fx(x + 12) + '" y="' + fx(y + 13) + '" width="6" height="6" rx="0" style="fill:var(--cr' + CRI[c.cr] + ')"/>' : '') +
        '<text x="' + fx(x + (c.cr ? 24 : 12)) + '" y="' + fx(y + 20) + '">' + esc(c.title) + '</text>').join('') + '</g>';
  }
  return s;
}

function renderEdges(L: Layout, cvm: CvMap | null, hd: Head[], many: boolean): string {
  let s = '';
  for (const e of L.edges) {
    const h = headOf(e.pts, e.k, e.dd); hd.push(h);
    if (cvm) { cvm.edges.push(new Path2D(pathD(e.pts))); continue; }
    // the edge's tooltip is made when the pointer first comes over it (edgeTitle)
    s += '<path class="' + h.cls + '" d="' + pathD(e.pts) + '"/>' + (many ? '' : '<path class="ah mk-' + headColor(h, E_NONE) + '" d="' + arrow(h, strokeW(h, E_NONE)) + '"/>');
  }
  if (many && !cvm) s += '<g class="ahs"></g>';
  return s;
}

function groupNode(n: GNode, x: number, y: number, ty: number, CRI: Record<string, number>): string {
  const cls = n.kind === 'more' ? ' moren' : n.kind === 'crate' ? ' craten' : ' grpn', tip = n.kind === 'more' ? (isEn() ? n.count.toLocaleString() + ' more functions in this ' + unit() + '. Click to expand +400' : '이 ' + unit() + '에서 지도에 다 그리지 않은 함수 ' + n.count.toLocaleString() + '개. 누르면 400개 더 그립니다') : n.label;
  return '<g class="gn' + cls + '" data-id="' + esc(n.id) + '" tabindex="0" role="button" transform="translate(' + fx(x) + ',' + fx(y) + ')"><title>' + esc(tip) + '</title>' +
    '<rect class="box" width="' + fx(n.w) + '" height="' + n.h + '" rx="2"/>' + (n.kind === 'crate' ? '<rect x="5" y="7" width="2" height="' + (n.h - 14) + '" rx="0" style="fill:var(--cr' + CRI[n.ref] + ')"/>' : '') +
    '<text x="16" y="' + ty + '">' + esc(n.label) + '</text></g>';
}

function renderNodes(L: Layout, cvm: CvMap | null, sp: Reach | null): string {
  const S = snap(), F = S.F, CRI = ctx().CRI;
  let s = '';
  for (const n of L.nodes) {
    const x = n.x - n.w / 2, y = n.y - n.h / 2, ty = n.h / 2 + 4;
    if (cvm) cvm.nodes.push(cvNode(n, x, y, ty, CRI, sp));
    if (n.kind === 'cmd' && n.c) { const c = n.c;
      s += '<g class="gn cmdn' + (c.d ? ' d-' + c.d : '') + '" data-id="' + esc(n.id) + '" tabindex="0" role="button" transform="translate(' + fx(x) + ',' + fx(y) + ')"><title>' + esc(c.verb + ' ' + c.label + ' · ' + c.desc) + '</title>' +
        '<rect class="box" width="' + fx(n.w) + '" height="' + n.h + '" rx="2"/><text class="vb" x="14" y="' + ty + '">' + esc(c.verb) + '</text><text x="' + fx(24 + tw(c.verb, MONO_S)) + '" y="' + ty + '">' + esc(c.label) + '</text>' +
        '<g class="badge" style="display:none"><rect/><text/></g>' + dmark(c.d, n.w) + '</g>';
    } else if (n.kind !== 'fn') {
      s += groupNode(n, x, y, ty, CRI);
    } else { const f = F[n.id], st = sp && sp.get(n.id);
      s += '<g class="gn' + (n.lib ? ' lib' : '') + (f.d ? ' d-' + f.d : '') + '" data-id="' + esc(n.id) + '" tabindex="0" role="button" transform="translate(' + fx(x) + ',' + fx(y) + ')"><title>' + esc(f.name + ' · ' + (f.lt ? tr('라이브러리가 부르는 구현: ', 'Library-called impl: ') + f.lt + ' · ' : '') + f.sum) + '</title>' +
        '<rect class="box" width="' + fx(n.w) + '" height="' + n.h + '" rx="2"/><rect x="5" y="7" width="2" height="' + (n.h - 14) + '" rx="0" style="fill:var(--cr' + CRI[f.cr] + ')"/>' +
        (sp ? '<text class="dn" x="16" y="' + ty + '">' + (st ? st.d : '–') + '</text>' : '') + '<text x="' + (sp ? 36 : 16) + '" y="' + ty + '">' + esc(n.label) + '</text>' + dmark(f.d, n.w) + '</g>';
    }
  }
  return s;
}

export function renderGraph(keepVP: boolean): void {
  const svg = $('#gsvg');
  const L = GL = buildLayout(gScope() === 'all' ? 'all' : cur()), sp = gScope() === 'cmd' ? shortest(cur()) : null;
  const hd: Head[] = [], many = Object.keys(L.pos).length > FADE_LIMIT, onCv = Object.keys(L.pos).length > CANVAS_NODES || L.edges.length > CANVAS_EDGES;
  const cvm: CvMap | null = onCv ? { nodes: [], edges: [], clusters: [] } : null;
  // on the canvas, the edges' tooltip is the map's own title (edgeTip)
  let s = (onCv ? '<title id="getip"></title>' : '') + '<g id="vp">';
  s += renderClusters(L, cvm);
  s += renderEdges(L, cvm, hd, many);
  s += renderNodes(L, cvm, sp);
  svg.innerHTML = s + '</g>';
  // fading hundreds of nodes at once keeps the browser redrawing the map for the whole fade
  svg.classList.toggle('many', many); svg.classList.toggle('cv', !!cvm);
  const pc = painter(); pc.setMap(cvm); ($('#gcv') as HTMLCanvasElement).hidden = !cvm; TIP = null;
  renderMini();
  const nodes = [...svg.querySelectorAll<SVGGElement>('.gn')], badges: [number, SVGGElement][] = [];
  nodes.forEach((g, i) => { const b = g.querySelector<SVGGElement>('.badge'); if (b) badges.push([i, b]); });
  DR = {
    nodes, edges: [...svg.querySelectorAll<SVGPathElement>('.ge')], hd, mini: [...$('#gmini').querySelectorAll<SVGElement>('.mini-n')], badges,
    ns: nodes.map(() => 0), es: hd.map(() => E_NONE), ms: nodes.map(() => 'mini-n'),
    heads: [...svg.querySelectorAll<SVGPathElement>('.ge + .ah')], ahs: svg.querySelector<SVGGElement>('.ahs'), lay: many && !cvm ? arrowLayers(hd) : [], looks: '', ad: [],
    cv: cvm, bl: nodes.map(() => null), on: false, base: [],
  };
  if (cvm) { sizeCanvas(); DR.base = nodes.map(baseClass); }
  measured(() => { if (keepVP) setVP(); else initialView(); });
  applyHighlight();
}

/** Called after every highlight pass over the drawn map (the state chart marks its functions). */
export const mapHooks: (() => void)[] = [];

/** Gives an edge its tooltip the first time the pointer comes over it: thousands of <title>
 * elements in the map would be restyled with their edges on every click. */
function edgeTitle(p: Element): void {
  if (!GL || !DR || p.firstChild || !p.classList.contains('ge')) return;
  const i = DR.edges.indexOf(p as SVGPathElement), e = GL.edges[i]; if (!e) return;
  const t = document.createElementNS('http://www.w3.org/2000/svg', 'title');
  t.textContent = edgeText(e);
  p.appendChild(t);
}
const edgeText = (e: Layout['edges'][number]): string => nodeName(e.v) + ' → ' + nodeName(e.w) + (e.cond ? ' ' + e.cond : '') + (e.n > 1 ? ' · ' + (isEn() ? e.n.toLocaleString() + ' calls' : '호출 ' + e.n.toLocaleString() + '개') : '');

/** A canvas map's edges as short segments in a grid, made when the pointer first comes over it:
 * x0, y0, x1, y1 and the edge, five numbers a segment. */
let TIP: { seg: number[]; grid: Map<string, number[]> } | null = null;
const CELL = 48;
function tipGrid(L: Layout): { seg: number[]; grid: Map<string, number[]> } {
  const seg: number[] = [], grid = new Map<string, number[]>();
  const add = (x0: number, y0: number, x1: number, y1: number, ei: number) => {
    const si = seg.length; seg.push(x0, y0, x1, y1, ei);
    for (let gx = Math.floor(Math.min(x0, x1) / CELL); gx <= Math.floor(Math.max(x0, x1) / CELL); gx++)
      for (let gy = Math.floor(Math.min(y0, y1) / CELL); gy <= Math.floor(Math.max(y0, y1) / CELL); gy++) { const k = gx + ',' + gy, c = grid.get(k); if (c) c.push(si); else grid.set(k, [si]); }
  };
  L.edges.forEach((e, ei) => {
    // the curve pathD draws: quadratic pieces through the midpoints, each cut in six
    const p = e.pts; let x = p[0].x, y = p[0].y;
    if (p.length === 2) { add(x, y, p[1].x, p[1].y, ei); return; }
    for (let i = 1; i < p.length - 1; i++) {
      const last = i === p.length - 2, cx = p[i].x, cy = p[i].y, ex = last ? p[i + 1].x : (p[i].x + p[i + 1].x) / 2, ey = last ? p[i + 1].y : (p[i].y + p[i + 1].y) / 2, sx = x, sy = y;
      for (let j = 1; j <= 6; j++) { const t = j / 6, u = 1 - t, nx = u * u * sx + 2 * u * t * cx + t * t * ex, ny = u * u * sy + 2 * u * t * cy + t * t * ey; add(x, y, nx, ny, ei); x = nx; y = ny; }
    }
  });
  return { seg, grid };
}
/** The edge nearest to a map point, within `tol` (map units), or -1. */
function edgeAt(px: number, py: number, tol: number): number {
  if (!GL) return -1;
  const T = TIP || (TIP = tipGrid(GL)), seen = new Set<number>();
  let best = -1, bd = tol * tol;
  for (let gx = Math.floor((px - tol) / CELL); gx <= Math.floor((px + tol) / CELL); gx++)
    for (let gy = Math.floor((py - tol) / CELL); gy <= Math.floor((py + tol) / CELL); gy++)
      for (const si of T.grid.get(gx + ',' + gy) || []) {
        if (seen.has(si)) continue; seen.add(si);
        const [x0, y0, x1, y1] = T.seg.slice(si, si + 4), dx = x1 - x0, dy = y1 - y0, l = dx * dx + dy * dy;
        const t = l ? Math.max(0, Math.min(1, ((px - x0) * dx + (py - y0) * dy) / l)) : 0, ex = x0 + t * dx - px, ey = y0 + t * dy - py, d = ex * ex + ey * ey;
        if (d <= bd) { bd = d; best = T.seg[si + 4]; }
      }
  return best;
}
/** On a canvas map the edge under the pointer is named by the map's title (a tooltip). */
function edgeTip(svg: SVGSVGElement, e: PointerEvent | null): void {
  const t = document.getElementById('getip'); if (!t || !GL || !DR || !DR.cv) return;
  let s = '';
  if (e && !(e.target as Element).closest('.gn')) {
    const r = svg.getBoundingClientRect(), i = edgeAt((e.clientX - r.left - vp.x) / vp.k, (e.clientY - r.top - vp.y) / vp.k, 4 / vp.k);
    if (i >= 0) s = edgeText(GL.edges[i]);
  }
  if (t.textContent !== s) t.textContent = s;
}

/** Each layout's edges as adjacency lists, made once. */
const ADJ = new WeakMap<Layout, { fwd: Record<string, string[]>; rev: Record<string, string[]> }>();
function adjacency(L: Layout) {
  let a = ADJ.get(L);
  if (!a) { const fwd: Record<string, string[]> = {}, rev: Record<string, string[]> = {}; for (const e of L.edges) { (fwd[e.v] = fwd[e.v] || []).push(e.w); (rev[e.w] = rev[e.w] || []).push(e.v); } ADJ.set(L, a = { fwd, rev }); }
  return a;
}

function walk(start: string, adj: Record<string, string[]>): Set<string> {
  const seen = new Set<string>(), q = [start];
  while (q.length) {
    const u = q.pop() as string;
    for (const v of adj[u] || []) if (!seen.has(v)) { seen.add(v); q.push(v); }
  }
  seen.delete(start);
  return seen;
}

function highlightPaths(L: Layout) {
  const S = inspected(), has = !!(S && L.pos[S]), on = gEmph() && has, { fwd, rev } = adjacency(L);
  const up = has && S ? walk(S, rev) : new Set<string>(), down = has && S ? walk(S, fwd) : new Set<string>();
  // each command's distance to the selected function, from one backward search
  const kin = new Map(has && S ? kinship(S).map(k => [k.c.id, k]) : []);
  return { S, on, up, down, kin };
}

type Highlight = ReturnType<typeof highlightPaths>;

function nodeFlags(id: string, cmdCur: string, { S, on, up, down }: Highlight): number {
  let flags = id === cmdCur ? N_CUR : 0;
  if (id === S) flags |= N_SEL;
  else if (on) flags |= up.has(id) ? N_UP : down.has(id) ? N_DOWN : N_DIM;
  return flags;
}

function edgeState(v: string, w: string, { S, on, up, down }: Highlight): number {
  if (!on) return E_NONE;
  if (up.has(v) && (up.has(w) || w === S)) return E_UP;
  if ((v === S || down.has(v)) && (down.has(w) || (v === S && w === S))) return E_DOWN;
  return E_DIM;
}

function highlightNodes(L: Layout, R: Drawn, paths: Highlight): void {
  const cmdCur = 'cmd:' + cur();
  L.nodes.forEach((n, i) => {
    const fl = nodeFlags(n.id, cmdCur, paths);
    const was = R.ns[i]; if (fl === was) return;
    // a canvas map's nodes are drawn from these flags: the unpainted SVG node keeps only sel and cur
    const g = R.nodes[i], dom = R.cv ? N_SEL | N_CUR : -1;
    for (const [bit, c] of NFLAGS) if ((fl ^ was) & bit & dom) g.classList.toggle(c, !!(fl & bit));
    R.ns[i] = fl;
  });
}

function updateBadges(L: Layout, R: Drawn, kin: Map<string, Kin>): void {
  // only what changed is written: a rewritten attribute makes the browser redo the whole map
  const set = (el: Element, k: string, v: string) => { if (el.getAttribute(k) !== v) el.setAttribute(k, v); };
  for (const [i, b] of R.badges) {
    const g = R.nodes[i], k = kin.get(L.nodes[i].id.slice(4));
    if (!k) { R.bl[i] = null; if (b.style.display !== 'none') b.style.display = 'none'; continue; }
    const label = isEn() ? k.d + (k.d === 1 ? ' hop' : ' hops') + (k.ind ? ' · ind' : '') : k.d + '촌' + (k.ind ? ' · 간접' : '');
    b.classList.toggle('ind', !!k.ind); if (b.style.display) b.style.display = '';
    const t = b.querySelector('text') as SVGTextElement;
    if (t.textContent === label) { const was = R.bl[i]; if (was) was.ind = !!k.ind; continue; }
    const w = tw(label, '600 10.5px "JetBrains Mono", ui-monospace, monospace') + 14;
    const bx = +((g.querySelector('.box') as SVGElement).getAttribute('width') as string) - w + 6, r = b.querySelector('rect') as SVGRectElement;
    R.bl[i] = { label, ind: !!k.ind, x: +fx(bx), w: +fx(w) };
    set(r, 'x', fx(bx)); set(r, 'y', '-12'); set(r, 'width', fx(w)); set(r, 'height', '18'); set(r, 'rx', '0');
    set(t, 'x', fx(bx + w / 2)); set(t, 'y', '1'); t.textContent = label;
  }
}

function highlightEdges(L: Layout, R: Drawn, paths: Highlight): void {
  let changed = false;
  L.edges.forEach((e, i) => {
    const st = edgeState(e.v, e.w, paths), was = R.es[i];
    if (st === was) return;
    R.es[i] = st; changed = true;
    if (R.cv) return;
    const h = R.hd[i], sw = strokeW(h, st);
    R.edges[i].setAttribute('class', h.cls + E_CLASS[st]);
    if (!R.ahs && sw !== strokeW(h, was)) R.heads[i].setAttribute('d', arrow(h, sw));
  });
  R.on = paths.on;
  if (R.ahs && (changed || !R.looks)) drawHeads(R);
}

/** Marks the selected function, what leads to it (up) and what it calls on (down). */
export function applyHighlight(): void {
  if (!GL || !DR || view() !== 'graph') return;
  const L = GL, R = DR, paths = highlightPaths(L), { S, on, up, down } = paths;
  highlightNodes(L, R, paths);
  updateBadges(L, R, paths.kin);
  highlightEdges(L, R, paths);
  L.nodes.forEach((n, i) => { const id = n.id, c = 'mini-n' + (id === S ? ' sel' : on && up.has(id) ? ' up' : on && down.has(id) ? ' down' : ''); if (c !== R.ms[i]) { R.mini[i].setAttribute('class', c); R.ms[i] = c; } });
  for (const h of mapHooks) h();
  if (R.cv) paint();
}
/** A large map's arrowheads: one path for each look (colour, faded or not) and layer. Paths whose
 * arrowheads did not change are left as they are. */
function drawHeads(R: Drawn): void {
  const parts = new Map<string, string[]>(), cls = new Map<string, string>();
  R.hd.forEach((h, i) => {
    const st = R.es[i], c = headColor(h, st), key = E_ORDER[st] + c + '.' + R.lay[i];
    const p = parts.get(key); if (p) p.push(arrow(h, strokeW(h, st))); else { parts.set(key, [arrow(h, strokeW(h, st))]); cls.set(key, 'ah mk-' + c + (st === E_DIM ? ' dim' : '')); }
  });
  const keys = [...parts.keys()].sort(), looks = keys.join(' ') || ' ', ds = keys.map(k => (parts.get(k) as string[]).join(''));
  const g = R.ahs as SVGGElement;
  if (looks !== R.looks) g.innerHTML = keys.map((k, j) => '<path class="' + cls.get(k) + '" d="' + ds[j] + '"/>').join('');
  else ds.forEach((d, j) => { if (d !== R.ad[j]) (g.children[j] as SVGPathElement).setAttribute('d', d); });
  R.looks = looks; R.ad = ds;
}
function renderMini(): void {
  const m = $('#gmini'); if (!GL) { m.innerHTML = ''; return; }
  m.setAttribute('viewBox', '0 0 ' + fx(GL.w) + ' ' + fx(GL.h)); m.setAttribute('preserveAspectRatio', 'xMidYMid meet');
  let s = '';
  for (const c of GL.clusters) for (const [rx, ry, rw, rh] of c.rects) s += '<rect class="mini-cl" x="' + fx(rx) + '" y="' + fx(ry) + '" width="' + fx(rw) + '" height="' + fx(rh) + '"/>';
  for (const n of GL.nodes) s += '<rect class="mini-n" data-id="' + esc(n.id) + '" x="' + fx(n.x - n.w / 2) + '" y="' + fx(n.y - n.h / 2) + '" width="' + fx(n.w) + '" height="' + n.h + '" rx="0"/>';
  m.innerHTML = s + '<rect class="mini-vp" id="minivp"/>';
}
/** The map's box while the view is being placed (see `measured`), else null. */
let BOX: DOMRect | null = null;
/** Runs `f` with the map's box read once. Each step that places the view moves the map or the
 * minimap's frame; reading the box again after that made the browser lay the page out again. */
function measured(f: () => void): void {
  if (BOX) { f(); return; }
  BOX = $('#gsvg').getBoundingClientRect();
  try { f(); } finally { BOX = null; }
}
const mapBox = (): DOMRect => BOX || $('#gsvg').getBoundingClientRect();
function updateMiniVP(): void {
  const r = mapBox(), v = document.getElementById('minivp'); if (!v || !r.width) return;
  v.setAttribute('x', fx(-vp.x / vp.k)); v.setAttribute('y', fx(-vp.y / vp.k)); v.setAttribute('width', fx(r.width / vp.k)); v.setAttribute('height', fx(r.height / vp.k));
}
function centerOn(gx: number, gy: number, k: number): void { const r = mapBox(); vp = { k, x: r.width / 2 - gx * k, y: r.height / 2 - gy * k }; setVP(); }
function initialView(): void {
  fit(); if (!GL || vp.k >= 0.75) return;
  const id = inspected(), S = id && GL.pos[id];
  if (!id || !S) { const c = GL.nodes.find(x => x.kind === 'cmd'); if (c) centerOn(c.x, c.y, 0.85); return; }
  // frame the selected function together with every caller chain back to the command
  const seen = walk(id, adjacency(GL).rev);
  seen.add(id);
  let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
  for (const s of seen) { const n = GL.pos[s]; x0 = Math.min(x0, n.x - n.w / 2); x1 = Math.max(x1, n.x + n.w / 2); y0 = Math.min(y0, n.y - n.h / 2); y1 = Math.max(y1, n.y + n.h / 2); }
  const r = mapBox();
  const kf = 0.9 * Math.min(r.width / (x1 - x0 + 40), r.height / (y1 - y0 + 40));
  if (kf >= 0.7) { centerOn((x0 + x1) / 2, (y0 + y1) / 2, Math.min(1, kf)); return; }
  // the chain does not fit: keep the selected function in view, low enough to show its nearest callers
  centerOn(S.x, S.y - r.height * 0.12 / 0.85, 0.85);
}
function setVP(): void {
  const g = document.getElementById('vp'); if (g) g.setAttribute('transform', 'translate(' + fx(vp.x) + ',' + fx(vp.y) + ') scale(' + vp.k.toFixed(4) + ')'); updateMiniVP(); askPaint();
}
export function fit(): void {
  if (!GL) return;
  measured(() => {
    const r = mapBox(); if (!r.width || !GL) return;
    const k = Math.min(r.width / GL.w, r.height / GL.h, 1.15);
    vp = { k, x: (r.width - GL.w * k) / 2, y: (r.height - GL.h * k) / 2 }; setVP();
  });
}
export function zoomAt(f: number, px: number, py: number): void { const k = Math.min(3, Math.max(0.12, vp.k * f)); vp.x = px - (px - vp.x) * (k / vp.k); vp.y = py - (py - vp.y) * (k / vp.k); vp.k = k; setVP(); }
export function focusSel(): void { const id = inspected(), n = GL && id && GL.pos[id]; if (n) measured(() => centerOn(n.x, n.y, Math.max(vp.k, 0.85))); }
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
  // The map is given its size in pixels. Sized by percent, Chromium lays out every text in it again
  // in each layout of the whole page that follows a layout of the map (as when a click redraws the
  // detail panel and restyles the map): 40-70ms on a 400-function map. Hidden, it goes back to 100%.
  new ResizeObserver(([en]) => {
    const { width, height } = en.contentRect, px = (v: number) => (width && height ? v + 'px' : '');
    if (svg.style.width !== px(width)) svg.style.width = px(width);
    if (svg.style.height !== px(height)) svg.style.height = px(height);
    if (DR && DR.cv && sizeCanvas()) paint();
  }).observe(svg.parentElement as HTMLElement);
  // a canvas map follows the theme, and classes given to its nodes from outside (the state chart's marks)
  const restyle = () => { if (PAINTER) { PAINTER.restyle(); askPaint(); } };
  if (window.matchMedia) window.matchMedia('(prefers-color-scheme: dark)').addEventListener('change', restyle);
  new MutationObserver(restyle).observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] });
  MO = new MutationObserver(recs => { if (syncBase(recs)) askPaint(); });
  MO.observe(svg, { attributes: true, attributeFilter: ['class'], subtree: true });
  let dn: { x: number; y: number; vx: number; vy: number; node: SVGElement | null; moved: boolean; pid: number } | null = null;
  svg.addEventListener('pointerdown', e => { if (e.button !== 0) return; dn = { x: e.clientX, y: e.clientY, vx: vp.x, vy: vp.y, node: (e.target as Element).closest('.gn'), moved: false, pid: e.pointerId }; });
  svg.addEventListener('pointermove', e => {
    if (!dn) return; const dx = e.clientX - dn.x, dy = e.clientY - dn.y;
    if (!dn.moved && Math.hypot(dx, dy) > 4) { dn.moved = true; try { svg.setPointerCapture(dn.pid); } catch { /* the pointer is gone */ } svg.classList.add('dragging'); }
    if (dn.moved) { vp.x = dn.vx + dx; vp.y = dn.vy + dy; setVP(); }
  });
  svg.addEventListener('pointerup', () => { if (dn && !dn.moved && dn.node) pick(dn.node.dataset.id as string); svg.classList.remove('dragging'); dn = null; });
  svg.addEventListener('pointercancel', () => { svg.classList.remove('dragging'); dn = null; });
  svg.addEventListener('pointerover', e => edgeTitle(e.target as Element));
  svg.addEventListener('pointermove', e => { if (!dn || !dn.moved) edgeTip(svg, e); });
  svg.addEventListener('pointerleave', () => edgeTip(svg, null));
  svg.addEventListener('wheel', e => { e.preventDefault(); const r = svg.getBoundingClientRect(); zoomAt(Math.exp(-e.deltaY * 0.0015), e.clientX - r.left, e.clientY - r.top); }, { passive: false });
  svg.addEventListener('keydown', e => { const n = (e.target as Element).closest && (e.target as Element).closest<SVGElement>('.gn'); if (n && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); pick(n.dataset.id as string); } });
}
