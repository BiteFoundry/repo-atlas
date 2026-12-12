// Large graph maps painted on a canvas. A map of hundreds of functions is thousands of SVG
// elements, and a click restyled, laid out and painted most of them again: on WebKitGTK without a
// GPU a click took 100-600ms, most of it painting the whole map. Here the map is a picture: the
// look of everything in its usual state (or everything faded, once a function is selected) is
// drawn once per view into two layers, edges and nodes, and a click copies those and draws on top
// only what differs from them (the selected function and its paths). The SVG keeps the nodes,
// unpainted, so that the pointer, the keyboard, tooltips and the probes find them as before.
//
// Colours, widths, dashes and fonts come from the template's CSS: each look (an element's class
// list) is given once to a hidden copy of the map's elements (#gprobe) and read back.
//
// WebKitGTK paints a canvas without a GPU at a high cost for each call, whatever its size: 300
// curves stroked one by one took 40-130ms more than as one path. So all elements of one look are
// one path, stroked or filled once. Faded edges that cross no longer darken each other where they
// cross, the one difference from the SVG.

export interface CvNode {
  /** top left corner, size, corner radius */
  x: number; y: number; w: number; h: number; rx: number;
  /** the crate colour bar (a CSS colour variable), if any */
  bar: string | null;
  /** text, x, y and kind (TEXT, VERB, DIST: the classes '', 'vb', 'dn') */
  texts: [string, number, number, number][];
  /** the comparison mark (add, mod, del) and its label */
  dm: string | null; dmLabel: string;
}
export const TEXT = 0, VERB = 1, DIST = 2;
export interface CvCluster { cls: string; rects: [number, number, number, number][]; titles: [number, number][]; title: string; bar: string | null }
export interface CvBadge { label: string; ind: boolean; x: number; w: number }
export interface CvMap { nodes: CvNode[]; edges: Path2D[]; clusters: CvCluster[] }
/** What a frame shows, asked of the map's owner (graph.ts) for each element. */
export interface CvLooks {
  /** the layers' look: everything faded (a function is selected) or everything as usual */
  dim: boolean;
  /** a node's or an edge's classes, in the layers (base) or as it is now */
  node(i: number, base: boolean): string;
  edge(i: number, base: boolean): string;
  head(i: number, base: boolean): [Path2D, string];
  /** whether element i looks otherwise than in the layers */
  nodeOff(i: number): boolean;
  edgeOff(i: number): boolean;
  badge(i: number): CvBadge | null;
}

interface Ink { fill: string; stroke: string; sw: number; dash: number[]; fo: number; so: number; op: number; font: string; size: number; strike: boolean; ls: string; show: boolean }
interface NodeInk { g: Ink; box: Ink; text: Ink; vb: Ink; dn: Ink; dm: Ink; dmText: Ink }

const SVGNS = 'http://www.w3.org/2000/svg';
const none = (v: string): boolean => !v || v === 'none' || v === 'transparent' || v === 'rgba(0, 0, 0, 0)';
function inkOf(el: Element): Ink {
  const s = getComputedStyle(el), dash = s.strokeDasharray;
  return {
    fill: s.fill, stroke: s.stroke, sw: parseFloat(s.strokeWidth) || 0, dash: !dash || dash === 'none' ? [] : dash.split(/[ ,]+/).map(parseFloat).filter(v => v >= 0),
    fo: +s.fillOpacity, so: +s.strokeOpacity, op: +s.opacity, font: s.fontStyle + ' ' + s.fontWeight + ' ' + s.fontSize + ' ' + s.fontFamily,
    size: parseFloat(s.fontSize) || 12, strike: (s.textDecorationLine || s.textDecoration || '').indexOf('line-through') >= 0, ls: s.letterSpacing, show: s.display !== 'none',
  };
}
/** A canvas painted by the processor. WebKitGTK otherwise paints canvases with Skia's GPU backend,
 * which without a GPU is Mesa's llvmpipe on every core: a click cost several hundred milliseconds
 * of processor time there. willReadFrequently asks for a canvas in memory (WebKit and Chromium). */
const ctx2d = (cv: HTMLCanvasElement): CanvasRenderingContext2D => cv.getContext('2d', { willReadFrequently: true }) as CanvasRenderingContext2D;
/** The elements of each look as one path, in the order the looks first come. */
function joined(list: number[], look: (i: number) => string, path: (i: number) => Path2D): Map<string, Path2D> {
  const out = new Map<string, Path2D>();
  for (const i of list) { const k = look(i); let p = out.get(k); if (!p) out.set(k, p = new Path2D()); p.addPath(path(i)); }
  return out;
}
function rrect(c: CanvasRenderingContext2D, x: number, y: number, w: number, h: number, r: number): void {
  if (c.roundRect) { c.roundRect(x, y, w, h, r); return; }
  r = Math.min(r, w / 2, h / 2);
  c.moveTo(x + r, y); c.arcTo(x + w, y, x + w, y + h, r); c.arcTo(x + w, y + h, x, y + h, r); c.arcTo(x, y + h, x, y, r); c.arcTo(x, y, x + w, y, r); c.closePath();
}

export class MapCanvas {
  private c: CanvasRenderingContext2D;
  private probe: SVGSVGElement;
  private pn: SVGGElement; private pe: SVGPathElement; private ph: SVGPathElement; private pc: SVGGElement; private pb: SVGGElement;
  private inks = new Map<string, unknown>();
  /** marks and badges of faded nodes, drawn whole and then faded (as the SVG fades a node), at the scale `spriteAt` */
  private sprites = new Map<string, HTMLCanvasElement>(); private spriteAt = 0;
  private map: CvMap | null = null;
  private w = 0; private h = 0; private dpr = 1;
  /** the two layers and what they were drawn for */
  private le: HTMLCanvasElement; private ln: HTMLCanvasElement; private lkey = '';

  constructor(private cv: HTMLCanvasElement, host: HTMLElement) {
    this.c = ctx2d(cv);
    this.le = document.createElement('canvas'); this.ln = document.createElement('canvas');
    const p = this.probe = document.createElementNS(SVGNS, 'svg') as SVGSVGElement;
    p.id = 'gprobe'; p.setAttribute('aria-hidden', 'true');
    p.innerHTML = '<g class="gn"><rect class="box"/><text>x</text><text class="vb">x</text><text class="dn">x</text><g class="dm"><rect/><text>x</text></g></g>' +
      // the arrowhead before the edge: the template colours an arrowhead that follows an edge (.ge.up + .ah)
      '<path class="ah"/><path class="ge"/><g class="gcl"><rect class="area"/><text>x</text></g><g class="gn"><g class="badge"><rect/><text>x</text></g></g>';
    host.appendChild(p);
    const gs = p.querySelectorAll<SVGGElement>(':scope > g');
    this.pn = gs[0]; this.pc = gs[1]; this.pb = gs[2];
    this.pe = p.querySelector('.ge') as SVGPathElement; this.ph = p.querySelector('.ah') as SVGPathElement;
  }
  /** Colours follow the theme: forget them when it changes. */
  restyle(): void { this.inks.clear(); this.sprites.clear(); this.lkey = ''; }
  setMap(m: CvMap | null): void { this.map = m; this.lkey = ''; }
  resize(w: number, h: number): boolean {
    const dpr = window.devicePixelRatio || 1;
    if (w === this.w && h === this.h && dpr === this.dpr) return false;
    this.w = w; this.h = h; this.dpr = dpr; this.lkey = '';
    const W = Math.max(1, Math.round(w * dpr)), H = Math.max(1, Math.round(h * dpr));
    for (const cv of [this.cv, this.le, this.ln]) { cv.width = W; cv.height = H; }
    this.cv.style.width = w + 'px'; this.cv.style.height = h + 'px';
    return true;
  }

  private ink<T>(key: string, read: () => T): T {
    let v = this.inks.get(key) as T | undefined;
    if (v === undefined) { v = read(); this.inks.set(key, v); }
    return v;
  }
  private nodeInk(cls: string, dm: string | null): NodeInk {
    return this.ink('n' + cls + '|' + dm, () => {
      const g = this.pn; g.setAttribute('class', cls);
      const t = g.children, dmg = t[4] as SVGGElement; dmg.setAttribute('class', 'dm' + (dm ? ' d-' + dm : ''));
      return { g: inkOf(g), box: inkOf(t[0]), text: inkOf(t[1]), vb: inkOf(t[2]), dn: inkOf(t[3]), dm: inkOf(dmg.children[0]), dmText: inkOf(dmg.children[1]) };
    });
  }
  private badgeInk(cls: string, ind: boolean): { rect: Ink; text: Ink } {
    return this.ink('b' + cls + '|' + ind, () => {
      this.pb.setAttribute('class', cls); const b = this.pb.children[0]; b.setAttribute('class', 'badge' + (ind ? ' ind' : ''));
      return { rect: inkOf(b.children[0]), text: inkOf(b.children[1]) };
    });
  }
  private edgeInk(cls: string): Ink { return this.ink('e' + cls, () => { this.pe.setAttribute('class', cls); return inkOf(this.pe); }); }
  private headInk(cls: string): Ink { return this.ink('h' + cls, () => { this.ph.setAttribute('class', cls); return inkOf(this.ph); }); }
  private clusterInk(cls: string): { area: Ink; text: Ink } {
    return this.ink('c' + cls, () => { this.pc.setAttribute('class', cls); return { area: inkOf(this.pc.children[0]), text: inkOf(this.pc.children[1]) }; });
  }
  private color(v: string | null): string { return v ? this.ink('v' + v, () => getComputedStyle(this.probe).getPropertyValue(v).trim()) : ''; }

  /** Draws the map at the view `vp` (the SVG's translate and scale). */
  draw(vp: { x: number; y: number; k: number }, L: CvLooks, sig: string): void {
    const m = this.map; if (!m || !this.w || !this.h) return;
    const key = [vp.x, vp.y, vp.k, this.w, this.h, this.dpr, L.dim, sig].join(' ');
    if (key !== this.lkey) { this.layers(m, vp, L); this.lkey = key; }
    const c = this.c, d = this.dpr;
    if (this.spriteAt !== d * vp.k) { this.sprites.clear(); this.spriteAt = d * vp.k; }
    c.setTransform(1, 0, 0, 1, 0, 0); c.globalAlpha = 1; c.clearRect(0, 0, this.cv.width, this.cv.height);
    c.drawImage(this.le, 0, 0);
    c.setTransform(d * vp.k, 0, 0, d * vp.k, d * vp.x, d * vp.y);
    const offE: number[] = [], offN: number[] = [];
    for (let i = 0; i < m.edges.length; i++) if (L.edgeOff(i)) offE.push(i);
    for (let i = 0; i < m.nodes.length; i++) if (L.nodeOff(i)) offN.push(i);
    // the paths drawn on the layers: what leads to the selected function last, on top
    const rank = (i: number) => { const k = L.edge(i, false); return k.indexOf(' up') >= 0 ? 2 : k.indexOf(' down') >= 0 ? 1 : 0; };
    offE.sort((a, b) => rank(a) - rank(b) || a - b);
    this.edges(m, offE, i => L.edge(i, false));
    this.heads(offE, i => L.head(i, false));
    c.setTransform(1, 0, 0, 1, 0, 0); c.globalAlpha = 1; c.drawImage(this.ln, 0, 0);
    c.setTransform(d * vp.k, 0, 0, d * vp.k, d * vp.x, d * vp.y);
    this.nodes(m, offN, i => L.node(i, false));
    this.badges(m, L);
    c.globalAlpha = 1;
  }
  private layers(m: CvMap, vp: { x: number; y: number; k: number }, L: CvLooks): void {
    const keep = this.c, d = this.dpr, all = (n: number) => Array.from({ length: n }, (_, i) => i);
    if (this.spriteAt !== d * vp.k) { this.sprites.clear(); this.spriteAt = d * vp.k; }
    for (const [cv, f] of [[this.le, () => { this.clusters(m); this.edges(m, all(m.edges.length), i => L.edge(i, true)); this.heads(all(m.edges.length), i => L.head(i, true)); }],
      [this.ln, () => this.nodes(m, all(m.nodes.length), i => L.node(i, true))]] as [HTMLCanvasElement, () => void][]) {
      const c = ctx2d(cv);
      c.setTransform(1, 0, 0, 1, 0, 0); c.globalAlpha = 1; c.clearRect(0, 0, cv.width, cv.height);
      c.setTransform(d * vp.k, 0, 0, d * vp.k, d * vp.x, d * vp.y);
      this.c = c; f();
    }
    this.c = keep;
  }
  private clusters(m: CvMap): void {
    const c = this.c;
    for (const cl of m.clusters) {
      const k = this.clusterInk(cl.cls), a = k.area;
      for (const [x, y, w, h] of cl.rects) {
        c.beginPath(); rrect(c, x, y, w, h, 0);
        if (!none(a.fill)) { c.globalAlpha = a.fo * a.op; c.fillStyle = a.fill; c.fill(); }
        if (!none(a.stroke) && a.sw) { c.globalAlpha = a.so * a.op; c.strokeStyle = a.stroke; c.lineWidth = a.sw; c.setLineDash(a.dash); c.stroke(); }
      }
      const t = k.text, bar = this.color(cl.bar);
      for (const [x, y] of cl.titles) {
        if (bar) { c.globalAlpha = 1; c.fillStyle = bar; c.beginPath(); rrect(c, x + 12, y + 13, 6, 6, 0); c.fill(); }
        c.globalAlpha = t.fo * t.op; c.fillStyle = t.fill; c.font = t.font; this.spacing(t.ls);
        c.fillText(cl.title, x + (cl.bar ? 24 : 12), y + 20);
      }
      this.spacing('0px');
    }
  }
  private spacing(ls: string): void {
    const c = this.c as CanvasRenderingContext2D & { letterSpacing?: string };
    if ('letterSpacing' in c) c.letterSpacing = !ls || ls === 'normal' ? '0px' : ls;
  }
  private edges(m: CvMap, list: number[], cls: (i: number) => string): void {
    const c = this.c;
    for (const [k, p] of joined(list, cls, i => m.edges[i])) {
      const e = this.edgeInk(k); if (none(e.stroke) || !e.sw) continue;
      c.strokeStyle = e.stroke; c.lineWidth = e.sw; c.setLineDash(e.dash); c.globalAlpha = e.so * e.op; c.stroke(p);
    }
    c.setLineDash([]);
  }
  private heads(list: number[], head: (i: number) => [Path2D, string]): void {
    const c = this.c, hs = list.map(head);
    for (const [k, p] of joined(hs.map((_, j) => j), j => hs[j][1], j => hs[j][0])) {
      const e = this.headInk(k); if (none(e.fill)) continue;
      c.fillStyle = e.fill; c.globalAlpha = e.fo * e.op; c.fill(p);
    }
  }
  /** Nodes do not overlap, so each part is drawn for all nodes of a look at once. */
  private nodes(m: CvMap, list: number[], cls: (i: number) => string): void {
    const inks = list.map(i => this.nodeInk(cls(i), m.nodes[i].dm));
    const looks = new Map<NodeInk, number[]>();
    list.forEach((i, j) => { const k = inks[j], g = looks.get(k); if (g) g.push(i); else looks.set(k, [i]); });
    this.nodeBoxes(m, looks);
    this.nodeLabels(m, list, inks);
    this.nodeMarks(m, looks);
  }
  private nodeBoxes(m: CvMap, looks: Map<NodeInk, number[]>): void {
    const c = this.c;
    for (const [k, ids] of looks) {
      const b = k.box, op = k.g.op;
      c.beginPath(); for (const i of ids) { const n = m.nodes[i]; rrect(c, n.x, n.y, n.w, n.h, n.rx); }
      if (!none(b.fill)) { c.globalAlpha = op * b.fo; c.fillStyle = b.fill; c.fill(); }
      if (!none(b.stroke) && b.sw) { c.globalAlpha = op * b.so; c.strokeStyle = b.stroke; c.lineWidth = b.sw; c.setLineDash(b.dash); c.stroke(); c.setLineDash([]); }
      // the crate bars, one path per colour
      const bars = new Map<string, number[]>();
      for (const i of ids) { const bar = m.nodes[i].bar; if (bar) { const g = bars.get(bar); if (g) g.push(i); else bars.set(bar, [i]); } }
      c.globalAlpha = op;
      for (const [bar, bi] of bars) { c.fillStyle = this.color(bar); c.beginPath(); for (const i of bi) { const n = m.nodes[i]; rrect(c, n.x + 5, n.y + 7, 2, n.h - 14, 0); } c.fill(); }
    }
  }
  private nodeLabels(m: CvMap, list: number[], inks: NodeInk[]): void {
    const c = this.c;
    // the texts, grouped by look
    const groups = new Map<string, [Ink, number, CvNode, string, number, number][]>();
    list.forEach((i, j) => {
      const n = m.nodes[i], k = inks[j];
      for (const [s, x, y, kind] of n.texts) {
        const t = kind === VERB ? k.vb : kind === DIST ? k.dn : k.text, op = k.g.op * t.fo * t.op, key = t.font + '|' + t.fill + '|' + op;
        const g = groups.get(key), row: [Ink, number, CvNode, string, number, number] = [t, op, n, s, x, y];
        if (g) g.push(row); else groups.set(key, [row]);
      }
    });
    for (const rows of groups.values()) {
      const [t, op] = rows[0]; c.globalAlpha = op; c.fillStyle = t.fill; c.font = t.font;
      for (const [, , n, s, x, y] of rows) {
        c.fillText(s, n.x + x, n.y + y);
        if (t.strike) { const w = c.measureText(s).width; c.fillRect(n.x + x, n.y + y - t.size * 0.3, w, Math.max(1, t.size / 14)); }
      }
    }
  }
  private nodeMarks(m: CvMap, looks: Map<NodeInk, number[]>): void {
    const c = this.c;
    // the comparison marks
    c.textAlign = 'center';
    for (const [k, ids] of looks) {
      const marked = ids.filter(i => m.nodes[i].dm); if (!marked.length) continue;
      const op = k.g.op;
      if (op < 1) {
        // a faded node's mark: its label stays readable on its box, as in the SVG
        c.globalAlpha = op;
        for (const i of marked) { const n = m.nodes[i]; c.drawImage(this.sprite('m' + n.dm + n.dmLabel + k.dm.fill, 30, 15, s => this.mark(s, k, n.dmLabel)), n.x + n.w - 22, n.y - 8, 30, 15); }
        continue;
      }
      c.globalAlpha = op * k.dm.fo; c.fillStyle = k.dm.fill; c.beginPath();
      for (const i of marked) { const n = m.nodes[i]; rrect(c, n.x + n.w - 22, n.y - 8, 30, 15, 0); }
      c.fill();
      c.globalAlpha = op * k.dmText.fo; c.fillStyle = k.dmText.fill; c.font = k.dmText.font;
      for (const i of marked) { const n = m.nodes[i]; c.fillText(n.dmLabel, n.x + n.w - 7, n.y + 3); }
    }
    c.textAlign = 'start';
  }
  /** A small picture of w x h map units, drawn at the scale of the map on screen. */
  private sprite(key: string, w: number, h: number, draw: (c: CanvasRenderingContext2D) => void): HTMLCanvasElement {
    let cv = this.sprites.get(key);
    if (!cv) {
      const s = this.spriteAt || 1; cv = document.createElement('canvas'); cv.width = Math.max(1, Math.ceil(w * s)); cv.height = Math.max(1, Math.ceil(h * s));
      const c = ctx2d(cv); c.scale(cv.width / w, cv.height / h); draw(c); this.sprites.set(key, cv);
    }
    return cv;
  }
  private mark(c: CanvasRenderingContext2D, k: NodeInk, label: string): void {
    c.globalAlpha = k.dm.fo; c.fillStyle = k.dm.fill; c.beginPath(); rrect(c, 0, 0, 30, 15, 0); c.fill();
    c.globalAlpha = k.dmText.fo; c.fillStyle = k.dmText.fill; c.font = k.dmText.font; c.textAlign = 'center'; c.fillText(label, 15, 11);
  }
  private badges(m: CvMap, L: CvLooks): void {
    const c = this.c; c.textAlign = 'center';
    m.nodes.forEach((n, i) => {
      const b = L.badge(i); if (!b) return;
      const cls = L.node(i, false), op = this.nodeInk(cls, n.dm).g.op, k = this.badgeInk(cls, b.ind);
      if (op < 1) {
        c.globalAlpha = op;
        c.drawImage(this.sprite('b' + b.label + b.w + k.rect.fill + k.text.fill, b.w, 18, s => {
          s.globalAlpha = k.rect.fo; s.fillStyle = k.rect.fill; s.beginPath(); rrect(s, 0, 0, b.w, 18, 0); s.fill();
          s.globalAlpha = k.text.fo; s.fillStyle = k.text.fill; s.font = k.text.font; s.textAlign = 'center'; s.fillText(b.label, b.w / 2, 13);
        }), n.x + b.x, n.y - 12, b.w, 18);
        return;
      }
      c.globalAlpha = op * k.rect.fo; c.fillStyle = k.rect.fill; c.beginPath(); rrect(c, n.x + b.x, n.y - 12, b.w, 18, 0); c.fill();
      c.globalAlpha = op * k.text.fo; c.fillStyle = k.text.fill; c.font = k.text.font; c.fillText(b.label, n.x + b.x + b.w / 2, n.y + 1);
    });
    c.textAlign = 'start';
  }
}
