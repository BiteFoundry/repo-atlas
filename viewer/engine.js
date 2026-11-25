/* Repo Atlas engine: pure computations over atlas data (schema repo-atlas/1). No DOM, no I/O.
   Used by the viewer (scripts/pack.mjs inlines this file) and by scripts/golden.mjs.

   Ordering rules. Any other implementation (the Rust engine) must follow them; the golden files under fixtures/ check it.
   - Functions, edges and commands keep the order they have in the data. A function added by a commit goes
     to the end, a modified one keeps its place, a removed one leaves. Edges added by a commit go to the end
     of their source function's list.
   - Shortest paths: breadth-first from the handler, edges in data order. A node's best entry is replaced only
     by a strictly better (steps, indirect crossings) pair, so among equal paths the first one found wins.
   - Kinship list: steps, then indirect crossings, then command order.
   - Impact: kind (new, dir, ind, data), then steps, then command order.
   - Search: score descending, then function order. */
(function (root) {
  'use strict';
  const INDIRECT = new Set(['chan', 'spawn', 'net']);
  const KIND_ORDER = { new: 0, dir: 1, ind: 2, data: 3 };

  // schema records -> the short field names the viewer uses
  const toF = f => ({ id: f.id, symbol: f.symbol, cr: f.crate, name: f.name, file: f.file, line: f.line, sum: f.summary || '', kw: f.keywords || [], code: f.code || '', hash: f.hash || '',
    hub: f.hub ? '저장소 전체에서 ' + f.hub.callers + '곳이 호출' : '', note: f.note || '' });
  const toE = e => ({ to: e.to, k: e.kind, cond: e.cond || '', via: e.via || '', conf: e.conf || '' });
  const toC = c => ({ id: c.id, g: c.group, verb: c.verb, label: c.label, root: c.root, desc: c.desc || '', reg: c.reg || '' });

  const withCmdIndex = s => { s.CMD = Object.fromEntries(s.CMDS.map(c => [c.id, c])); return s; };
  const cloneSnap = s => withCmdIndex({
    F: Object.fromEntries(Object.entries(s.F).map(([k, v]) => [k, Object.assign({}, v)])),
    E: Object.fromEntries(Object.entries(s.E).map(([k, es]) => [k, es.map(e => Object.assign({}, e))])),
    CMDS: s.CMDS.map(c => Object.assign({}, c)),
  });

  function applyChange(s, c) {
    const d = c.delta || {}, fx = d.functions || {}, ex = d.edges || {}, cx = d.commands || {};
    for (const f of (fx.added || []).concat(fx.modified || [])) s.F[f.id] = toF(f);
    for (const id of fx.removed || []) { delete s.F[id]; delete s.E[id]; for (const k of Object.keys(s.E)) s.E[k] = s.E[k].filter(e => e.to !== id); }
    for (const e of ex.removed || []) s.E[e.from] = (s.E[e.from] || []).filter(x => x.to !== e.to);
    for (const e of ex.added || []) (s.E[e.from] = s.E[e.from] || []).push(toE(e));
    for (const id of cx.removed || []) s.CMDS = s.CMDS.filter(x => x.id !== id);
    for (const cm of cx.added || []) s.CMDS.push(toC(cm));
    withCmdIndex(s);
  }

  function bfs(Em, start) {
    const best = new Map([[start, { d: 1, ind: 0, prev: null, e: null }]]), q = [start];
    while (q.length) {
      const u = q.shift(), bu = best.get(u);
      for (const e of Em[u] || []) {
        if (e.d === 'del') continue;
        const nd = bu.d + 1, ni = bu.ind + (INDIRECT.has(e.k) ? 1 : 0), bv = best.get(e.to);
        if (!bv || nd < bv.d || (nd === bv.d && ni < bv.ind)) { best.set(e.to, { d: nd, ind: ni, prev: u, e }); q.push(e.to); }
      }
    }
    return best;
  }
  function chainOf(sp, id) { const ids = [], edges = []; let c = id; while (c) { const b = sp.get(c); ids.unshift(c); if (b.e) edges.unshift(b.e); c = b.prev; } return { ids, edges }; }

  // per-snapshot cache of shortest-path maps, keyed by command id
  const SP_CACHE = new WeakMap();
  function shortest(snap, cmdId) {
    let m = SP_CACHE.get(snap); if (!m) SP_CACHE.set(snap, m = new Map());
    if (!m.has(cmdId)) m.set(cmdId, bfs(snap.E, snap.CMD[cmdId].root));
    return m.get(cmdId);
  }
  function reachAll(snap, start) { const seen = new Set([start]), q = [start]; while (q.length) { const u = q.pop(); for (const e of snap.E[u] || []) if (!seen.has(e.to)) { seen.add(e.to); q.push(e.to); } } return seen; }
  function pathTo(snap, cmdId, id) {
    const s = shortest(snap, cmdId); if (!s.has(id)) return null;
    const out = []; let cur = id;
    while (cur) { const b = s.get(cur); out.unshift({ id: cur, e: b.e }); cur = b.prev; }
    return out;
  }
  function kinship(snap, id) {
    return snap.CMDS.map(c => { const b = shortest(snap, c.id).get(id); if (!b) return null;
      const via = [...new Set(pathTo(snap, c.id, id).filter(p => p.e && INDIRECT.has(p.e.k)).map(p => p.e.via.replace(' ⇢', '')))];
      return { c, d: b.d, ind: b.ind, via };
    }).filter(Boolean).sort((a, b) => a.d - b.d || a.ind - b.ind);
  }
  function callersOf(snap, id) { const r = []; for (const [f, es] of Object.entries(snap.E)) for (const e of es) if (e.to === id) r.push({ id: f, e }); return r; }
  function nearestCmd(snap, id) { const k = kinship(snap, id); return k.length ? k[0] : null; }

  const SUFFIX = ['에서는','에서','으로','하면','되는','하는','어디야','어디서','까지','부터','은','는','이','가','을','를','에','의','도','로','야'];
  function tokens(q) {
    return q.toLowerCase().split(/[^0-9a-z가-힣_]+/).filter(Boolean)
      .map(t => { for (const s of SUFFIX) if (t.length > s.length + 1 && t.endsWith(s)) return t.slice(0, -s.length); return t; })
      .filter(t => t.length >= 2);
  }
  function search(snap, q) {
    const ql = q.toLowerCase(), tk = tokens(q), res = [];
    for (const f of Object.values(snap.F)) {
      const hay = (f.name + ' ' + f.sum + ' ' + f.kw.join(' ')).toLowerCase();
      let s = 0;
      for (const k of f.kw) if (ql.includes(k.toLowerCase())) s += 3;
      for (const t of tk) if (hay.includes(t)) s += 1;
      if (s > 0) res.push({ f, s });
    }
    return res.sort((a, b) => b.s - a.s).slice(0, 6);
  }

  function lineDiff(a, b) {
    const A = a.split('\n'), B = b.split('\n'), n = A.length, m = B.length;
    const L = Array.from({ length: n + 1 }, () => new Array(m + 1).fill(0));
    for (let i = n - 1; i >= 0; i--) for (let j = m - 1; j >= 0; j--) L[i][j] = A[i] === B[j] ? L[i + 1][j + 1] + 1 : Math.max(L[i + 1][j], L[i][j + 1]);
    const out = []; let i = 0, j = 0;
    while (i < n && j < m) {
      if (A[i] === B[j]) { out.push([' ', A[i], i, j]); i++; j++; }
      else if (L[i + 1][j] >= L[i][j + 1]) { out.push(['-', A[i], i, null]); i++; }
      else { out.push(['+', B[j], null, j]); j++; }
    }
    while (i < n) { out.push(['-', A[i], i, null]); i++; }
    while (j < m) { out.push(['+', B[j], null, j]); j++; }
    return out;
  }
  function fnOps(f) { return f.d === 'mod' ? lineDiff(f.prevCode, f.code) : f.code.split('\n').map((l, i) => [f.d === 'add' ? '+' : '-', l, i, i]); }

  function load(DATA) {
    const crateName = Object.fromEntries(DATA.crates.map(c => [c.id, c.name]));
    const F = {}, E = {};
    for (const f of DATA.base.functions) F[f.id] = toF(f);
    for (const e of DATA.base.edges) (E[e.from] = E[e.from] || []).push(toE(e));
    const base = withCmdIndex({ F, E, CMDS: DATA.base.commands.map(toC) });
    const commits = [Object.assign({}, DATA.base.commit, { when: DATA.base.commit.mergedAt || '', base: true })]
      .concat((DATA.commits || []).map(c => Object.assign({}, c, { when: c.mergedAt || '' })));
    const shaIdx = Object.fromEntries(commits.map((c, i) => [c.sha, i]));
    const tests = (DATA.tests || []).map(t => ({ name: t.name, cr: t.crate, kind: t.kind || '', entry: t.entry || [], since: t.since ? shaIdx[t.since] : 0 }));
    const couplings = (DATA.couplings || []).map(g => ({ id: g.id, label: g.label, fns: g.functions, note: g.note || '' }));
    const policy = DATA.policy || {};
    const fullRun = (policy.fullRunPaths || []).map(s => new RegExp(s));
    const A = { DATA, crateName, base, commits, tests, couplings, policy };
    A.snapshot = i => { const s = cloneSnap(base); for (let k = 1; k <= i; k++) applyChange(s, commits[k]); return s; };
    A.diff = (bi, hi) => computeDiff(A, fullRun, bi, hi);
    return A;
  }

  // Compares two snapshots of the history and works out impact, test selection and the PR verdict.
  // Everything returned is data; the viewer turns reasons and rules into sentences.
  function computeDiff(A, fullRun, bi, hi) {
    const B = A.snapshot(bi), H = A.snapshot(hi), st = {};
    for (const id of Object.keys(H.F)) { if (!B.F[id]) st[id] = 'add'; else if ((B.F[id].hash || B.F[id].code) !== (H.F[id].hash || H.F[id].code)) st[id] = 'mod'; }
    for (const id of Object.keys(B.F)) if (!H.F[id]) st[id] = 'del';
    const U = cloneSnap(H);
    for (const id of Object.keys(st)) if (st[id] === 'del') U.F[id] = Object.assign({}, B.F[id]);
    for (const id of Object.keys(U.F)) { U.F[id].d = st[id] || ''; if (st[id] === 'mod') U.F[id].prevCode = B.F[id].code; }
    const key = (a, e) => a + '>' + e.to, bE = new Set(), hE = new Set();
    for (const [a, es] of Object.entries(B.E)) for (const e of es) bE.add(key(a, e));
    for (const [a, es] of Object.entries(H.E)) for (const e of es) hE.add(key(a, e));
    let eAdd = 0, eDel = 0;
    for (const [a, es] of Object.entries(U.E)) for (const e of es) if (!bE.has(key(a, e))) { e.d = 'add'; eAdd++; }
    for (const [a, es] of Object.entries(B.E)) for (const e of es) if (!hE.has(key(a, e))) { (U.E[a] = U.E[a] || []).push(Object.assign({}, e, { d: 'del' })); eDel++; }
    const bc = new Set(B.CMDS.map(c => c.id)), cmdNew = H.CMDS.filter(c => !bc.has(c.id)).map(c => c.id);
    for (const c of U.CMDS) c.d = cmdNew.includes(c.id) ? 'add' : '';
    const files = [];
    for (let k = bi + 1; k <= hi; k++) for (const f of A.commits[k].files || []) files.push({ path: f.path, add: f.add, del: f.del, sha: A.commits[k].sha });
    const changed = Object.keys(st).filter(id => st[id] !== 'del'), removed = Object.keys(st).filter(id => st[id] === 'del');
    const groups = A.couplings.filter(g => g.fns.some(id => st[id]));
    const impact = [];
    for (const c of H.CMDS) {
      const sp = bfs(H.E, c.root); let best = null;
      const consider = (spx, id, kind) => { const b = spx.get(id); if (b && (!best || b.d < best.d || (b.d === best.d && b.ind < best.ind))) best = Object.assign({ d: b.d, ind: b.ind, via: id, kind: kind || (b.ind ? 'ind' : 'dir') }, chainOf(spx, id)); };
      for (const id of changed) consider(sp, id);
      if (removed.length && bc.has(c.id)) { const spb = bfs(B.E, c.root); for (const id of removed) consider(spb, id); }
      if (cmdNew.includes(c.id)) best = { d: 1, ind: 0, via: c.root, kind: 'new', ids: [c.root], edges: [] };
      if (!best) for (const g of groups) { const hit = g.fns.find(id => sp.has(id)); if (hit) { consider(sp, hit, 'data'); best.group = g; break; } }
      if (best) impact.push(Object.assign({ c }, best));
    }
    impact.sort((a, b) => KIND_ORDER[a.kind] - KIND_ORDER[b.kind] || a.d - b.d);
    const tests = [], skipped = [];
    for (const t of A.tests) {
      if ((t.since || 0) > hi) continue;
      let reason = null;
      if ((t.since || 0) > bi) reason = { kind: 'new' };
      else {
        let best = null;
        for (const en of t.entry) { if (!H.F[en]) continue; const sp = bfs(H.E, en);
          for (const id of changed) { const b = sp.get(id); if (b && (!best || b.d < best.d)) best = { id, d: b.d }; } }
        if (best) reason = { kind: 'call', fn: best.id, d: best.d };
        else for (const g of groups) {
          for (const en of t.entry) { if (!H.F[en]) continue; const sp = bfs(H.E, en); const hit = g.fns.find(id => sp.has(id) && !st[id]);
            if (hit) { reason = { kind: 'data', group: g.id, fn: hit }; break; } }
          if (reason) break;
        }
      }
      (reason ? tests : skipped).push(Object.assign({}, t, { reason }));
    }
    const deps = files.filter(f => fullRun.some(r => r.test(f.path)));
    const hubs = Object.keys(st).filter(id => U.F[id].hub), hubCrates = [...new Set(hubs.map(id => A.crateName[U.F[id].cr]))];
    const dyn = impact.some(x => x.edges.some(e => e.k === 'dyn'));
    const rules = [
      { id: 'deps', level: 'full', hit: deps.length > 0, evidence: { paths: deps.map(f => f.path) } },
      { id: 'coupling', level: 'widen', hit: groups.length > 0, evidence: { groups: groups.map(g => g.id) } },
      { id: 'hub', level: 'widen', hit: hubs.length > 0, evidence: { fns: hubs, crates: hubCrates } },
      { id: 'dyn', level: 'info', hit: dyn, evidence: {} },
    ];
    const verdict = rules.some(r => r.hit && r.level === 'full') ? 'full' : rules.some(r => r.hit && r.level === 'widen') ? 'widen' : 'select';
    const n = { add: 0, mod: 0, del: 0 }; for (const v of Object.values(st)) n[v]++;
    return { bi, hi, U, st, n, eAdd, eDel, cmdNew, files, impact, tests, skipped, rules, verdict, hubCrates };
  }

  root.AtlasEngine = { INDIRECT, load, bfs, chainOf, shortest, reachAll, pathTo, kinship, callersOf, nearestCmd, tokens, search, lineDiff, fnOps };
})(typeof globalThis !== 'undefined' ? globalThis : this);
