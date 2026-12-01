// Repo Atlas engine for the viewer: atlas-engine compiled to WebAssembly (crates/atlas-wasm),
// behind the same AtlasEngine API viewer/engine.js had. The engine holds the atlas; a snapshot's
// F and E are lazy maps that ask it for one record at a time and keep what they got, so a page
// with 56k functions makes objects only for what it shows. Every snapshot() call gives a fresh
// snapshot, as before. Code bodies of packed data are unpacked the first time one is read.
import initWasm, { Session, tokens as wasmTokens } from '../pkg/atlas_wasm.js';
import type * as S from './schema';

export const INDIRECT = new Set(['chan', 'spawn', 'net']);

export interface Fn {
  id: string; symbol?: string; cr: string; name: string; file: string; line: number; sum: string; kw: string[];
  code: string; hash: string; hub: string; note: string; d?: string; prevCode?: string; doc: string;
  /** the trait from outside the workspace this method implements (libTrait), or '' */
  lt: string;
}
export interface EdgeV { to: string; k: S.EdgeKind; cond: string; via: string; conf: string; d?: string; ctx?: [string | null, string | null][] }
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
export type Reason = { kind: 'new' } | { kind: 'call'; fn: string; d: number } | { kind: 'data'; group: string; fn: string }
  | { kind: 'dep'; depKind: 'const' | 'type' | 'helper'; id: string }
  | { kind: 'inputFile'; path: string } | { kind: 'coverage' };
export interface Impact { c: Cmd; d: number; ind: number; via: string; kind: 'new' | 'dir' | 'ind' | 'data'; ids: string[]; edges: EdgeV[]; group?: Group }
export interface Rule { id: 'deps' | 'coupling' | 'hub' | 'coverage' | 'dyn'; level: 'full' | 'widen' | 'info'; hit: boolean; evidence: Record<string, unknown> }
export interface Diff {
  bi: number; hi: number; readonly U: Snap; st: Record<string, 'add' | 'mod' | 'del'>; n: { add: number; mod: number; del: number };
  eAdd: number; eDel: number; cmdNew: string[]; files: { path: string; add: number; del: number; sha: string }[];
  impact: Impact[]; tests: (Test & { reason: Reason })[]; skipped: (Test & { reason: null })[]; rules: Rule[];
  verdict: 'select' | 'widen' | 'full'; hubCrates: string[]; packageScope: string[]; testCommand: string;
}
export interface Commit extends S.Commit { when: string; base?: boolean }
export interface Atlas {
  DATA: S.Atlas; crateName: Record<string, string>; readonly base: Snap; commits: Commit[]; tests: Test[]; couplings: Group[]; policy: S.Policy;
  snapshot(i: number): Snap;
  /** Comparing snapshot bi with hi. `json` is the engine's answer when already made (by a
   * helper), `U` the merged snapshot when already made (`merged`). */
  diff(bi: number, hi: number, made?: { json?: string; U?: Snap }): Diff;
  /** The merged snapshot of comparing bi with hi, as a diff's `U` */
  merged(bi: number, hi: number): Snap;
  /** each commit's verdict against the commit before it; null for the base */
  verdicts(): (Diff['verdict'] | null)[];
  /** the commits after bi up to hi that added or changed function id */
  touched(bi: number, hi: number, id: string): number[];
}

// rows as crates/atlas-wasm gives them
type FRow = [string, string | null, string, string, string, number, string | null, string[] | null, string | null, string, number | null, string | null, Mark, string | null, string | null, string | null];
type ERow = [string, S.EdgeKind, string | null, string | null, string | null, Mark, ([string | null, string | null][] | undefined)?];
type CRow = [string, string, string, string, string, string | null, string | null, Mark];
type Mark = 'add' | 'mod' | 'del' | '' | null;

const toE = (r: ERow): EdgeV => {
  const e: EdgeV = { to: r[0], k: r[1], cond: r[2] || '', via: r[3] || '', conf: r[4] || '' };
  if (r[5]) e.d = r[5];
  if (r[6] !== undefined) e.ctx = r[6];
  return e;
};
const toC = (r: CRow): Cmd => {
  const c: Cmd = { id: r[0], g: r[1], verb: r[2], label: r[3], root: r[4], desc: r[5] || '', reg: r[6] || '' };
  if (r[7] !== null) c.d = r[7];
  return c;
};
/** A function record. Without its code in the row, `code` (and `prevCode`) are read on first use. */
function toF(r: FRow, bodies: () => [string, string | null]): Fn {
  const f = { id: r[0], symbol: r[1] ?? undefined, cr: r[2], name: r[3], file: r[4], line: r[5], sum: r[6] || '', kw: r[7] || [], doc: r[14] || '', lt: r[15] || '' } as Fn;
  const mod = r[12] === 'mod';
  if (r[8] !== null) {
    f.code = r[8];
    if (mod) f.prevCode = r[13] || '';
  } else {
    let got: [string, string | null] | null = null;
    const read = () => got || (got = bodies());
    Object.defineProperty(f, 'code', { get: () => read()[0], enumerable: true, configurable: true });
    if (mod) Object.defineProperty(f, 'prevCode', { get: () => read()[1] || '', enumerable: true, configurable: true });
  }
  Object.assign(f, { hash: r[9] || '', hub: r[10] === null ? '' : '저장소 전체에서 ' + r[10] + '곳이 호출', note: r[11] || '' });
  if (r[12] !== null) f.d = r[12];
  return f;
}
/** A read-only map whose values are asked for on first use and kept. */
function lazyMap<T>(fetch: (k: string) => T | undefined, keys: () => string[]): Record<string, T> {
  const seen = new Map<string, T | undefined>();
  const get = (k: string): T | undefined => {
    if (!seen.has(k)) seen.set(k, fetch(k));
    return seen.get(k);
  };
  return new Proxy({} as Record<string, T>, {
    get: (_, k) => (typeof k === 'string' ? get(k) : undefined),
    has: (_, k) => typeof k === 'string' && get(k) !== undefined,
    ownKeys: () => keys(),
    getOwnPropertyDescriptor: (_, k) => {
      const v = typeof k === 'string' ? get(k) : undefined;
      return v === undefined ? undefined : { value: v, enumerable: true, configurable: true, writable: false };
    },
    set: () => false,
    deleteProperty: () => false,
  });
}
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
  return cmdStats(snap, snap.CMDS.map(c => c.id));
}
/** The same for the commands `ids` only, asked of the engine for those not asked before: a long
 * command list draws its top first. The map holds every command asked so far. */
export function cmdStats(snap: Snap, ids: string[]): Map<string, CmdStats> {
  let m = STATS.get(snap);
  if (!m) STATS.set(snap, m = new Map());
  const have = m, want = [...new Set(ids)].filter(id => !have.has(id) && snap.CMD[id]);
  if (want.length) {
    const { session, key } = viewOf(snap), at = new Map(snap.CMDS.map((c, i) => [c.id, i]));
    const rows: [number, number][] = JSON.parse(session.statsOf(key, JSON.stringify(want.map(id => at.get(id)))));
    want.forEach((id, j) => have.set(id, { n: rows[j][0], far: rows[j][0] ? rows[j][1] : -Infinity }));
  }
  return have;
}
const SUMMARY = new WeakMap<Snap, Map<string, Summary>>();
export function summary(snap: Snap, cmdId: string): Summary {
  let m = SUMMARY.get(snap); if (!m) SUMMARY.set(snap, m = new Map());
  let s = m.get(cmdId);
  if (!s) { const { session, key } = viewOf(snap); s = JSON.parse(session.summary(key, cmdId)) as Summary; m.set(cmdId, s); }
  return s;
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
/** Whether a command reaches a function, and if not, whether library code calls it (libTrait):
 * see atlas_engine::Reached. */
export type Reached = 'command' | 'library' | 'underLibrary' | 'nowhere';
const REACHED = new WeakMap<Snap, Map<string, Reached | null>>();
/** For each of `ids`: its Reached (null for no function of the snapshot), asked of the engine for
 * those not asked before. */
export function reachedOf(snap: Snap, ids: string[]): (Reached | null)[] {
  let m = REACHED.get(snap); if (!m) REACHED.set(snap, m = new Map());
  const have = m, want = [...new Set(ids)].filter(id => !have.has(id));
  if (want.length) {
    const { session, key } = viewOf(snap), r: (Reached | null)[] = JSON.parse(session.reachedOf(key, JSON.stringify(want)));
    want.forEach((id, i) => have.set(id, r[i]));
  }
  return ids.map(id => have.get(id) as Reached | null);
}
export const reached = (snap: Snap, id: string): Reached | null => reachedOf(snap, [id])[0];
/** The functions library code calls (libTrait, no command reaching them) that reach `id`, nearest
 * first, at most `limit`, and how many there are. */
export function libraryCallers(snap: Snap, id: string, limit: number): { ids: string[]; total: number } {
  const { session, key } = viewOf(snap);
  return JSON.parse(session.libraryCallers(key, id, limit));
}
export function callersOf(snap: Snap, id: string): { id: string; e: EdgeV }[] {
  const { session, key } = viewOf(snap), rows: [string, number][] = JSON.parse(session.callers(key, id));
  return rows.map(([from, n]) => ({ id: from, e: snap.E[from][n] }));
}
export function nearestCmd(snap: Snap, id: string): Kin | null { const k = kinship(snap, id); return k.length ? k[0] : null; }
export function tokens(q: string): string[] { return JSON.parse(wasmTokens(q)); }
/** Builds the snapshot's search index a little (up to n more functions); true when complete. */
export function prepareSearch(snap: Snap, n: number): boolean { const { session, key } = viewOf(snap); return session.prepareSearch(key, n); }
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
/** The compiled engine and its bytes, for a helper (see `helper`). */
let MODULE: WebAssembly.Module | null = null, BYTES: BufferSource | null = null;
/** Instantiates the WebAssembly engine from its bytes (or a URL to fetch them from, or a module). */
export function init(wasm: BufferSource | URL | string | WebAssembly.Module): Promise<unknown> {
  if (ready) return ready;
  if (wasm instanceof WebAssembly.Module) MODULE = wasm;
  else if (typeof wasm !== 'string' && !(wasm instanceof URL)) {
    BYTES = wasm;
    return ready = WebAssembly.compile(wasm).then(m => initWasm({ module_or_path: MODULE = m }));
  }
  return ready = initWasm({ module_or_path: wasm });
}

/** Bytes of base64 text. */
export function base64Bytes(raw: string): Uint8Array {
  const from = (Uint8Array as unknown as { fromBase64?: (s: string) => Uint8Array }).fromBase64;
  if (from) return from(raw);
  const s = atob(raw), b = new Uint8Array(s.length);
  for (let i = 0; i < s.length; i++) b[i] = s.charCodeAt(i);
  return b;
}
/** gzip'd bytes unpacked. */
export function gunzip(gz: Uint8Array): Promise<ArrayBuffer> {
  if (typeof DecompressionStream === 'undefined') return Promise.reject(new Error('이 브라우저는 압축 해제(DecompressionStream)를 지원하지 않습니다. 최신 Chrome, Edge, Firefox, Safari로 여세요.'));
  // written in one piece: a Blob's stream feeds it in small chunks
  const ds = new DecompressionStream('gzip'), wr = ds.writable.getWriter();
  wr.write(gz as BufferSource).catch(() => { /* the read below fails too */ });
  wr.close().catch(() => { /* the same */ });
  return new Response(ds.readable).arrayBuffer();
}
/** The engine `repo-atlas pack` put in the page (atlas-wasm, gzip+base64), unpacked and compiled
 * from the moment this script runs: it comes before the data in the page, which the browser goes
 * on reading meanwhile. Null on other pages. */
export const packedEngine: Promise<void> | null = (() => {
  const el = typeof document === 'undefined' ? null : document.getElementById('atlas-wasm');
  if (!el || el.dataset.encoding !== 'gzip+base64') return null;
  const p = gunzip(base64Bytes((el.textContent || '').trim())).then(init).then(() => undefined);
  p.catch(() => { /* the page reports it where it waits for the engine */ });
  return p;
})();

// A helper: this script again in a worker, with its own engine over the same packed data, so a
// comparison the first screen needs is made beside the page's own work. The page keeps all its
// answers: the helper only hands over the comparison's JSON, which is the same string the page's
// engine would give.
const SCRIPT: { url: string } | { text: string } | null = (() => {
  const s = typeof document === 'undefined' ? null : document.currentScript as HTMLScriptElement | null;
  return !s ? null : s.src ? { url: s.src } : { text: s.textContent || '' };
})();
interface HelperAsk { id: number; diff: [number, number] }
interface HelperAnswer { id: number; json?: string; error?: string }
declare const importScripts: unknown;
if (typeof importScripts === 'function' && typeof document === 'undefined') {
  const scope = globalThis as unknown as { onmessage: (e: MessageEvent) => void; postMessage(m: HelperAnswer): void };
  let session: Session | null = null, queue: Promise<void> = Promise.resolve();
  scope.postMessage({ id: -1 });
  scope.onmessage = ev => {
    const m = ev.data as { wasm: WebAssembly.Module | BufferSource; packed: Uint8Array; gzip?: boolean } | HelperAsk;
    queue = queue.then(async () => {
      if ('wasm' in m) { await init(m.wasm); session = fromPacked(m); return; }
      try {
        if (!session) throw new Error('helper: no engine');
        scope.postMessage({ id: m.id, json: session.diff(m.diff[0], m.diff[1]) });
      } catch (err) { scope.postMessage({ id: m.id, error: String(err) }); }
    }, () => { if ('id' in m) scope.postMessage({ id: m.id, error: 'helper: no engine' }); });
  };
}
export interface Helper {
  /** Settles when the worker runs (it needs the page's thread to start), or after `ms`. */
  started(ms: number): Promise<void>;
  /** Hands over the engine (`init` done) and the packed data: the helper starts reading them.
   * False when it cannot (then it is closed). */
  read(src: Source): boolean;
  /** `session.diff(bi, hi)` made by the helper */
  diff(bi: number, hi: number): Promise<string>;
  close(): void;
}
/** Starts a helper, or null where no worker can be made (then the page makes everything itself,
 * as before). Made early, so the worker is up when the data is read. */
export function helper(): Helper | null {
  if (!SCRIPT || typeof Worker === 'undefined') return null;
  let w: Worker, url: string | null = null;
  try {
    if ('url' in SCRIPT) w = new Worker(SCRIPT.url);
    else w = new Worker(url = URL.createObjectURL(new Blob([SCRIPT.text], { type: 'text/javascript' })));
  } catch { return null; }
  const asked = new Map<number, [(json: string) => void, (err: Error) => void]>();
  let next = 0, closed = false, up = false;
  const waiting: (() => void)[] = [];
  const fail = (why: string) => { for (const [, [, no]] of asked) no(new Error(why)); asked.clear(); };
  w.onmessage = ev => {
    const a = ev.data as HelperAnswer;
    if (a.id === -1) { up = true; waiting.splice(0).forEach(f => f()); return; }
    const p = asked.get(a.id); if (!p) return;
    asked.delete(a.id);
    if (a.json !== undefined) p[0](a.json); else p[1](new Error(a.error || 'helper'));
  };
  w.onerror = ev => { ev.preventDefault(); fail('helper: ' + (ev.message || 'error')); };
  w.onmessageerror = () => fail('helper: message');
  const h: Helper = {
    started: ms => up || closed ? Promise.resolve() : new Promise(ok => { waiting.push(ok); setTimeout(ok, ms); }),
    read(src) {
      if (closed || !('packed' in src) || !(MODULE || BYTES)) { h.close(); return false; }
      const data = { packed: src.packed, gzip: src.gzip };
      try { w.postMessage({ wasm: MODULE, ...data }); return true; } catch { /* a module that cannot be posted */ }
      try { w.postMessage({ wasm: BYTES, ...data }); return true; } catch { h.close(); return false; }
    },
    diff(bi, hi) {
      if (closed) return Promise.reject(new Error('helper closed'));
      const id = next++;
      return new Promise((ok, no) => { asked.set(id, [ok, no]); w.postMessage({ id, diff: [bi, hi] } as HelperAsk); });
    },
    close() { if (closed) return; closed = true; w.terminate(); if (url) URL.revokeObjectURL(url); fail('helper closed'); },
  };
  return h;
}
/** The helper of a page `repo-atlas pack` made, started with this script so that the worker is up
 * by the time the data is read (closed again when the data is not packed or no comparison is shown). */
export const pageHelper: Helper | null = packedEngine ? helper() : null;

/** What the page read: the atlas JSON (text or parsed), or packed data from repo-atlas pack with
 * its code chunks (gzip'd) given one at a time. */
export type Source = S.Atlas | { json: string } | { packed: Uint8Array; gzip?: boolean; code: (k: number) => Uint8Array };
const fromPacked = (src: { packed: Uint8Array; gzip?: boolean }): Session => src.gzip ? Session.fromPackedGz(src.packed) : Session.fromPacked(src.packed);

export function load(src: Source): Atlas {
  const session = 'packed' in src ? fromPacked(src)
    : new Session('json' in src ? src.json : JSON.stringify(src));
  const codePart = 'packed' in src ? src.code : null;
  const DATA: S.Atlas = JSON.parse(session.meta());
  const commitsData = DATA.commits || [];

  function build(key: string): Snap {
    const bodies = (id: string) => (): [string, string | null] => {
      if (codePart) for (const k of JSON.parse(session.missingCode(key, id)) as number[]) session.addCode(k, codePart(k));
      const r: FRow = JSON.parse(session.function(key, id));
      return [r[8] || '', r[13]];
    };
    const F = lazyMap<Fn>(id => {
      const r: FRow | null = JSON.parse(session.function(key, id));
      return r ? toF(r, bodies(id)) : undefined;
    }, () => JSON.parse(session.ids(key)));
    const E = lazyMap<EdgeV[]>(from => {
      const rows: ERow[] = JSON.parse(session.edges(key, from));
      return rows.length ? rows.map(toE) : undefined;
    }, () => JSON.parse(session.sources(key)));
    const CMDS = (JSON.parse(session.commands(key)) as CRow[]).map(toC);
    const snap = withCmdIndex({ F, E, CMDS });
    VIEW.set(snap, { session, key });
    return snap;
  }

  const crateName = Object.fromEntries(DATA.crates.map(c => [c.id, c.name]));
  const commits: Commit[] = [Object.assign({}, DATA.base.commit, { when: DATA.base.commit.mergedAt || '', base: true }) as Commit]
    .concat(commitsData.map((c): Commit => Object.assign({}, c, { when: c.mergedAt || '' })));
  const shaIdx: Record<string, number> = Object.fromEntries(commits.map((c, i) => [c.sha, i]));
  const toTest = (t: NonNullable<S.Atlas['tests']>[number]): Test => ({ name: t.name, cr: t.crate, kind: t.kind || '', entry: t.entry || [], since: t.since ? shaIdx[t.since] : 0 });
  const tests: Test[] = (DATA.tests || []).map(toTest);
  const couplings: Group[] = (DATA.couplings || []).map(g => ({ id: g.id, label: g.label, fns: g.functions, note: g.note || '' }));
  const policy = DATA.policy || { fullRunPaths: [] };

  function diff(bi: number, hi: number, made: { json?: string; U?: Snap } = {}): Diff {
    const r = JSON.parse(made.json ?? session.diff(bi, hi));
    const st: Diff['st'] = {}, n = { add: 0, mod: 0, del: 0 };
    for (const [id, c] of r.changes as [string, 'add' | 'mod' | 'del'][]) { st[id] = c; n[c]++; }
    let U: Snap | null = made.U || null;
    const impact: Impact[] = (r.impact as { command: string; kind: Impact['kind']; d: number; ind: number; via: string; path: string[]; group?: string }[]).map((x, j) => {
      const best: Impact = Object.assign({ c: toC(r.impactCommands[j]) }, { d: x.d, ind: x.ind, via: x.via, kind: x.kind, ids: x.path, edges: (r.impactEdges[j] as ERow[]).map(toE) });
      if (x.group) best.group = couplings.find(g => g.id === x.group);
      return best;
    });
    return {
      bi, hi, get U() { return U || (U = merged(bi, hi)); }, st, n,
      eAdd: r.edges.added.length, eDel: r.edges.removed.length, cmdNew: r.commandsAdded, files: r.files, impact,
      tests: (r.testIndex as number[]).map((t, j) => Object.assign({}, r.testRows?.[j] ? toTest(r.testRows[j]) : tests[t], { reason: r.tests[j].reason as Reason })),
      skipped: (r.skippedIndex as number[]).map((t, j) => Object.assign({}, r.skippedRows?.[j] ? toTest(r.skippedRows[j]) : tests[t], { reason: null })),
      rules: r.rules, verdict: r.verdict, hubCrates: r.hubCrates, packageScope: r.packageScope, testCommand: r.testCommand,
    };
  }
  const snapshot = (i: number): Snap => build('s:' + i);
  const merged = (bi: number, hi: number): Snap => build('d:' + bi + ':' + hi);
  const verdicts = (): (Diff['verdict'] | null)[] => JSON.parse(session.verdicts());
  const touched = (bi: number, hi: number, id: string): number[] => JSON.parse(session.touched(bi, hi, id));
  // the base snapshot is made when first read: the first screen shows a comparison
  let base: Snap | null = null;
  return { DATA, crateName, get base() { return base || (base = snapshot(0)); }, commits, tests, couplings, policy, snapshot, diff, merged, verdicts, touched };
}
