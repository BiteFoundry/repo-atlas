// Repo Atlas engine for the viewer: atlas-engine compiled to WebAssembly (crates/atlas-wasm),
// behind the same AtlasEngine API viewer/engine.js had. The viewer keeps the data it read; the
// engine answers with references into it, and this file turns them into the objects the viewer
// draws from. Snapshot objects are fresh on every call, as before, because the viewer marks them.
import initWasm, { Session, tokens as wasmTokens } from '../pkg/atlas_wasm.js';
import type * as S from './schema';

export const INDIRECT = new Set(['chan', 'spawn', 'net']);

export interface Fn {
  id: string; symbol?: string; cr: string; name: string; file: string; line: number; sum: string; kw: string[];
  code: string; hash: string; hub: string; note: string; d?: string; prevCode?: string;
}
export interface EdgeV { to: string; k: S.EdgeKind; cond: string; via: string; conf: string; d?: string }
export interface Cmd { id: string; g: string; verb: string; label: string; root: string; desc: string; reg: string; d?: string }
export interface Snap { F: Record<string, Fn>; E: Record<string, EdgeV[]>; CMDS: Cmd[]; CMD: Record<string, Cmd> }
export interface Step { d: number; ind: number; prev: string | null; e: EdgeV | null }
/** Shortest paths from one command, asked of the engine one function at a time. */
export interface Reach { has(id: string): boolean; get(id: string): Step | undefined }
export interface CmdStats { n: number; far: number }
export interface Summary { crates: [string, number][]; bounds: number }
export interface Kin { c: Cmd; d: number; ind: number; via: string[] }
export interface Test { name: string; cr?: string; kind: string; entry: string[]; since: number }
export interface Group { id: string; label: string; fns: string[]; note: string }
export type Reason = { kind: 'new' } | { kind: 'call'; fn: string; d: number } | { kind: 'data'; group: string; fn: string };
export interface Impact { c: Cmd; d: number; ind: number; via: string; kind: 'new' | 'dir' | 'ind' | 'data'; ids: string[]; edges: EdgeV[]; group?: Group }
export interface Rule { id: 'deps' | 'coupling' | 'hub' | 'dyn'; level: 'full' | 'widen' | 'info'; hit: boolean; evidence: Record<string, unknown> }
export interface Diff {
  bi: number; hi: number; readonly U: Snap; st: Record<string, 'add' | 'mod' | 'del'>; n: { add: number; mod: number; del: number };
  eAdd: number; eDel: number; cmdNew: string[]; files: { path: string; add: number; del: number; sha: string }[];
  impact: Impact[]; tests: (Test & { reason: Reason })[]; skipped: (Test & { reason: null })[]; rules: Rule[];
  verdict: 'select' | 'widen' | 'full'; hubCrates: string[];
}
export interface Commit extends S.Commit { when: string; base?: boolean }
export interface Atlas {
  DATA: S.Atlas; crateName: Record<string, string>; base: Snap; commits: Commit[]; tests: Test[]; couplings: Group[]; policy: S.Policy;
  snapshot(i: number): Snap; diff(bi: number, hi: number): Diff;
  /** each commit's verdict against the commit before it; null for the base */
  verdicts(): (Diff['verdict'] | null)[];
}

type Ref = [number, number];
type Marked = [number, number, string | null];

const toF = (f: S.Function): Fn => ({ id: f.id, symbol: f.symbol, cr: f.crate, name: f.name, file: f.file, line: f.line, sum: f.summary || '', kw: f.keywords || [], code: f.code || '', hash: f.hash || '',
  hub: f.hub ? '저장소 전체에서 ' + f.hub.callers + '곳이 호출' : '', note: f.note || '' });
const toE = (e: S.Edge): EdgeV => ({ to: e.to, k: e.kind, cond: e.cond || '', via: e.via || '', conf: e.conf || '' });
const toC = (c: S.Command): Cmd => ({ id: c.id, g: c.group, verb: c.verb, label: c.label, root: c.root, desc: c.desc || '', reg: c.reg || '' });
const withCmdIndex = (s: Omit<Snap, 'CMD'>): Snap => Object.assign(s, { CMD: Object.fromEntries(s.CMDS.map(c => [c.id, c])) });

// which engine view a snapshot (or its edge table) came from
const VIEW = new WeakMap<object, { session: Session; key: string }>();
const SP_CACHE = new WeakMap<Snap, Map<string, Reach>>();
const STATS = new WeakMap<Snap, Map<string, CmdStats>>();

function viewOf(x: object): { session: Session; key: string } {
  const v = VIEW.get(x);
  if (!v) throw new Error('AtlasEngine: this snapshot was not made by AtlasEngine.load');
  return v;
}

function lazyReach(snap: Snap, cmdId: string): Reach {
  const { session, key } = viewOf(snap), seen = new Map<string, Step | null>();
  const get = (id: string): Step | undefined => {
    let s = seen.get(id);
    if (s === undefined) {
      const r: [number, number, string | null, number | null] | null = JSON.parse(session.step(key, cmdId, id));
      s = r && { d: r[0], ind: r[1], prev: r[2], e: r[2] === null || r[3] === null ? null : snap.E[r[2]][r[3]] };
      seen.set(id, s);
    }
    return s || undefined;
  };
  return { has: id => !!get(id), get };
}

export function shortest(snap: Snap, cmdId: string): Reach {
  let m = SP_CACHE.get(snap); if (!m) SP_CACHE.set(snap, m = new Map());
  let r = m.get(cmdId);
  if (!r) { r = lazyReach(snap, cmdId); m.set(cmdId, r); }
  return r;
}
/** Functions each command reaches and its farthest step, for the command list. */
export function stats(snap: Snap): Map<string, CmdStats> {
  let m = STATS.get(snap);
  if (!m) {
    const { session, key } = viewOf(snap), rows: [number, number][] = JSON.parse(session.stats(key));
    m = new Map(snap.CMDS.map((c, i) => [c.id, { n: rows[i][0], far: rows[i][0] ? rows[i][1] : -Infinity }]));
    STATS.set(snap, m);
  }
  return m;
}
export function summary(snap: Snap, cmdId: string): Summary {
  const { session, key } = viewOf(snap);
  return JSON.parse(session.summary(key, cmdId));
}
/** For each entry function, whether it reaches `id`. */
export function reaching(snap: Snap, id: string, entries: string[]): boolean[] {
  const { session, key } = viewOf(snap);
  return JSON.parse(session.reaching(key, id, JSON.stringify(entries)));
}
/** What the graph map draws (see atlas_engine::Scene). */
export interface Scene {
  nodes: { kind: 'cmd' | 'fn' | 'more' | 'crate' | 'group'; ref: string; region: number; rank: number; count: number }[];
  regions: { kind: 'cmd' | 'crate' | 'crates'; cr: string | null }[];
  edges: { from: number; to: number; kind: string; arc: number | null; count: number }[];
  shown: number; total: number;
}
function sceneOf(raw: string): Scene {
  const j = JSON.parse(raw);
  return {
    nodes: j.nodes.map((n: [Scene['nodes'][0]['kind'], string, number, number, number | null]) => ({ kind: n[0], ref: n[1], region: n[2], rank: n[3], count: n[4] || 0 })),
    regions: j.regions.map((r: [Scene['regions'][0]['kind'], string | null]) => ({ kind: r[0], cr: r[1] })),
    edges: j.edges.map((e: [number, number, string, number | null, number]) => ({ from: e[0], to: e[1], kind: e[2], arc: e[3], count: e[4] })),
    shown: j.shown, total: j.total,
  };
}
/** One command's map: its functions up to `limit`, a "more" node per crate past it. */
export function scene(snap: Snap, cmdId: string, limit: number): Scene | null {
  const { session, key } = viewOf(snap), raw = session.scene(key, cmdId, limit);
  return raw === 'null' ? null : sceneOf(raw);
}
/** The whole repository's map, folded by crate past `limit` functions. */
export function repoScene(snap: Snap, limit: number): Scene {
  const { session, key } = viewOf(snap);
  return sceneOf(session.repoScene(key, limit));
}
export interface Placed { nodes: [number, number][]; regions: { rects: [number, number, number, number][]; titles: [number, number][] }[]; edges: number[][]; w: number; h: number }
/** Lays out nodes ([w, h, rank, region]) and edges (atlas-layout). */
export function layout(nodes: [number, number, number, number][], edges: [number, number][], regions: number): Placed {
  return JSON.parse(Session.layout(JSON.stringify({ nodes, edges, regions })));
}
export function reachAll(snap: Snap, start: string): Set<string> {
  const { session, key } = viewOf(snap), r: string[] = JSON.parse(session.reachAll(key, start));
  return new Set(r.length ? r : [start]);
}
export function pathTo(snap: Snap, cmdId: string, id: string): { id: string; e: EdgeV | null }[] | null {
  const { session, key } = viewOf(snap), rows: [string, number | null][] | null = JSON.parse(session.path(key, cmdId, id));
  return rows && rows.map(([fid, n], i) => ({ id: fid, e: i && n !== null ? snap.E[rows[i - 1][0]][n] : null }));
}
export function kinship(snap: Snap, id: string): Kin[] {
  const { session, key } = viewOf(snap), rows: [number, number, number, string[]][] = JSON.parse(session.kinship(key, id));
  return rows.map(([at, d, ind, via]) => ({ c: snap.CMDS[at], d, ind, via }));
}
export function callersOf(snap: Snap, id: string): { id: string; e: EdgeV }[] {
  const { session, key } = viewOf(snap), rows: [string, number][] = JSON.parse(session.callers(key, id));
  return rows.map(([from, n]) => ({ id: from, e: snap.E[from][n] }));
}
export function nearestCmd(snap: Snap, id: string): Kin | null { const k = kinship(snap, id); return k.length ? k[0] : null; }
export function tokens(q: string): string[] { return JSON.parse(wasmTokens(q)); }
export function search(snap: Snap, q: string): { f: Fn; s: number }[] {
  const { session, key } = viewOf(snap), rows: [string, number][] = JSON.parse(session.search(key, q));
  return rows.map(([id, s]) => ({ f: snap.F[id], s }));
}

// line diff of two code bodies, for display only (the engine compares hashes)
export type Op = [' ' | '-' | '+', string, number | null, number | null];
export function lineDiff(a: string, b: string): Op[] {
  const A = a.split('\n'), B = b.split('\n'), n = A.length, m = B.length;
  const L = Array.from({ length: n + 1 }, () => new Array<number>(m + 1).fill(0));
  for (let i = n - 1; i >= 0; i--) for (let j = m - 1; j >= 0; j--) L[i][j] = A[i] === B[j] ? L[i + 1][j + 1] + 1 : Math.max(L[i + 1][j], L[i][j + 1]);
  const out: Op[] = []; let i = 0, j = 0;
  while (i < n && j < m) {
    if (A[i] === B[j]) { out.push([' ', A[i], i, j]); i++; j++; }
    else if (L[i + 1][j] >= L[i][j + 1]) { out.push(['-', A[i], i, null]); i++; }
    else { out.push(['+', B[j], null, j]); j++; }
  }
  while (i < n) { out.push(['-', A[i], i, null]); i++; }
  while (j < m) { out.push(['+', B[j], null, j]); j++; }
  return out;
}
export function fnOps(f: Fn): Op[] { return f.d === 'mod' ? lineDiff(f.prevCode || '', f.code) : f.code.split('\n').map((l, i): Op => [f.d === 'add' ? '+' : '-', l, i, i]); }

let ready: Promise<unknown> | null = null;
/** Instantiates the WebAssembly engine from its bytes (or a URL to fetch them from). */
export function init(wasm: BufferSource | URL | string): Promise<unknown> {
  return ready || (ready = initWasm({ module_or_path: wasm }));
}

export function load(DATA: S.Atlas): Atlas {
  const session = new Session(JSON.stringify(DATA));
  const commitsData = DATA.commits || [];
  const deltaOf = (k: number): S.Delta => commitsData[k - 1].delta || {};
  const fnLists = new Map<number, S.Function[]>();
  const fnRec = ([src, i]: Ref): S.Function => {
    if (src === 0) return DATA.base.functions[i];
    let l = fnLists.get(src);
    if (!l) { const fx = deltaOf(src).functions || {}; fnLists.set(src, l = (fx.added || []).concat(fx.modified || [])); }
    return l[i];
  };
  const edgeRec = ([src, i]: Ref): S.Edge => src === 0 ? DATA.base.edges[i] : (deltaOf(src).edges || {}).added![i];
  const cmdRec = ([src, i]: Ref): S.Command => src === 0 ? DATA.base.commands[i] : (deltaOf(src).commands || {}).added![i];

  function build(key: string): Snap {
    const v: { functions: Marked[]; edges: [string, Marked[]][]; commands: Marked[]; previous: Record<string, Ref> } = JSON.parse(session.describe(key));
    const F: Record<string, Fn> = {}, E: Record<string, EdgeV[]> = {};
    for (const [src, i, mark] of v.functions) {
      const f = toF(fnRec([src, i]));
      if (mark !== null) { f.d = mark; if (mark === 'mod') f.prevCode = toF(fnRec(v.previous[f.id])).code; }
      F[f.id] = f;
    }
    for (const [from, items] of v.edges) E[from] = items.map(([src, i, mark]) => { const e = toE(edgeRec([src, i])); if (mark) e.d = mark; return e; });
    const CMDS = v.commands.map(([src, i, mark]) => { const c = toC(cmdRec([src, i])); if (mark !== null) c.d = mark; return c; });
    const snap = withCmdIndex({ F, E, CMDS });
    VIEW.set(snap, { session, key });
    return snap;
  }

  const crateName = Object.fromEntries(DATA.crates.map(c => [c.id, c.name]));
  const commits: Commit[] = [Object.assign({}, DATA.base.commit, { when: DATA.base.commit.mergedAt || '', base: true }) as Commit]
    .concat(commitsData.map((c): Commit => Object.assign({}, c, { when: c.mergedAt || '' })));
  const shaIdx: Record<string, number> = Object.fromEntries(commits.map((c, i) => [c.sha, i]));
  const tests: Test[] = (DATA.tests || []).map(t => ({ name: t.name, cr: t.crate, kind: t.kind || '', entry: t.entry || [], since: t.since ? shaIdx[t.since] : 0 }));
  const couplings: Group[] = (DATA.couplings || []).map(g => ({ id: g.id, label: g.label, fns: g.functions, note: g.note || '' }));
  const policy = DATA.policy || { fullRunPaths: [] };

  function diff(bi: number, hi: number): Diff {
    const r = JSON.parse(session.diff(bi, hi));
    const st: Diff['st'] = {}, n = { add: 0, mod: 0, del: 0 };
    for (const [id, c] of r.changes as [string, 'add' | 'mod' | 'del'][]) { st[id] = c; n[c]++; }
    let U: Snap | null = null;
    const impact: Impact[] = (r.impact as { command: string; kind: Impact['kind']; d: number; ind: number; via: string; path: string[]; group?: string }[]).map((x, j) => {
      const best: Impact = Object.assign({ c: toC(cmdRec(r.impactCommands[j])) }, { d: x.d, ind: x.ind, via: x.via, kind: x.kind, ids: x.path, edges: (r.impactEdges[j] as Ref[]).map(e => toE(edgeRec(e))) });
      if (x.group) best.group = couplings.find(g => g.id === x.group);
      return best;
    });
    return {
      bi, hi, get U() { return U || (U = build('d:' + bi + ':' + hi)); }, st, n,
      eAdd: r.edges.added.length, eDel: r.edges.removed.length, cmdNew: r.commandsAdded, files: r.files, impact,
      tests: (r.testIndex as number[]).map((t, j) => Object.assign({}, tests[t], { reason: r.tests[j].reason as Reason })),
      skipped: (r.skippedIndex as number[]).map(t => Object.assign({}, tests[t], { reason: null })),
      rules: r.rules, verdict: r.verdict, hubCrates: r.hubCrates,
    };
  }
  const snapshot = (i: number): Snap => build('s:' + i);
  const verdicts = (): (Diff['verdict'] | null)[] => JSON.parse(session.verdicts());
  return { DATA, crateName, base: snapshot(0), commits, tests, couplings, policy, snapshot, diff, verdicts };
}
