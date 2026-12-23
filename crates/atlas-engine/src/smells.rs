//! Deterministic structural code smell detectors (`god_function`, `hub`, `module_cycle`,
//! `duplicate`, `unreached`, `global_state`, `nested_loop`, `loop_hot_op`) (C10).
//! Implemented in Wave 3C Track 3C-1.

use crate::hotspots::{map_functions, norm_path, scan_loop_hot_ops};
use crate::{NowhereReach, RefsIndex, StaticMetrics, StaticMetricsIndex, View, build_refs_index};
use atlas_model::fx::FxHashSet;
use atlas_model::schema::{Atlas, EdgeKind, Function, RefKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmellKind {
    GodFunction,
    Hub,
    ModuleCycle,
    Duplicate,
    Unreached,
    GlobalState,
    NestedLoop,
    LoopHotOp,
}

impl SmellKind {
    pub const ALL: [Self; 8] = [
        Self::GodFunction,
        Self::Hub,
        Self::ModuleCycle,
        Self::Duplicate,
        Self::Unreached,
        Self::GlobalState,
        Self::NestedLoop,
        Self::LoopHotOp,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::GodFunction => "god_function",
            Self::Hub => "hub",
            Self::ModuleCycle => "module_cycle",
            Self::Duplicate => "duplicate",
            Self::Unreached => "unreached",
            Self::GlobalState => "global_state",
            Self::NestedLoop => "nested_loop",
            Self::LoopHotOp => "loop_hot_op",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "god_function" => Some(Self::GodFunction),
            "hub" => Some(Self::Hub),
            "module_cycle" => Some(Self::ModuleCycle),
            "duplicate" => Some(Self::Duplicate),
            "unreached" => Some(Self::Unreached),
            "global_state" => Some(Self::GlobalState),
            "nested_loop" => Some(Self::NestedLoop),
            "loop_hot_op" => Some(Self::LoopHotOp),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SmellSeverity {
    High,
    Medium,
    Low,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SmellOptions {
    pub kind: Option<SmellKind>,
    pub scope_prefix: Option<String>,
    pub krate: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SmellItem {
    pub kind: SmellKind,
    pub severity: SmellSeverity,
    pub score: f64,
    pub target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(rename = "crate", skip_serializing_if = "Option::is_none")]
    pub krate: Option<String>,
    pub reason: String,
    pub metrics: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SmellsResult {
    pub counts: BTreeMap<String, usize>,
    pub total: usize,
    pub items: Vec<SmellItem>,
}

/// Detects structural smells across the active snapshot: every kind, or only `opts.kind`.
/// Items come most severe first, then by score; `counts` always has all eight kinds.
pub fn smells(
    atlas: &Atlas,
    view: &View<'_>,
    static_metrics: &StaticMetricsIndex,
    refs_index: Option<&RefsIndex>,
    opts: &SmellOptions,
) -> SmellsResult {
    SmellsResult::of_kinds(
        &SmellKind::ALL,
        atlas,
        view,
        static_metrics,
        refs_index,
        opts,
    )
}

impl SmellsResult {
    /// [`smells`] with the detectors of `kinds` alone, the others' counts being 0. `opts.kind` still
    /// applies.
    pub fn of_kinds(
        kinds: &[SmellKind],
        atlas: &Atlas,
        view: &View<'_>,
        static_metrics: &StaticMetricsIndex,
        refs_index: Option<&RefsIndex>,
        opts: &SmellOptions,
    ) -> SmellsResult {
        let cx = Cx {
            atlas,
            view,
            metrics: static_metrics,
            prefix: norm_path(opts.scope_prefix.as_deref().unwrap_or_default()).into_owned(),
            krate: opts.krate.as_deref(),
        };
        let mut items = Vec::new();
        for kind in SmellKind::ALL {
            if !kinds.contains(&kind) || opts.kind.is_some_and(|k| k != kind) {
                continue;
            }
            match kind {
                SmellKind::GodFunction => cx.god_functions(&mut items),
                SmellKind::Hub => cx.hubs(&mut items),
                SmellKind::ModuleCycle => cx.module_cycles(&mut items),
                SmellKind::Duplicate => cx.duplicates(&mut items),
                SmellKind::Unreached => cx.unreached(&mut items),
                SmellKind::GlobalState => cx.global_state(refs_index, &mut items),
                SmellKind::NestedLoop => cx.nested_loops(&mut items),
                SmellKind::LoopHotOp => cx.loop_hot_ops(&mut items),
            }
        }
        fn rest(i: &SmellItem) -> (&str, &str, Option<&str>, Option<u32>) {
            (i.kind.as_str(), &i.target, i.file.as_deref(), i.line)
        }
        items.sort_by(|a, b| {
            (a.severity.cmp(&b.severity))
                .then(b.score.total_cmp(&a.score))
                .then_with(|| rest(a).cmp(&rest(b)))
        });
        let mut counts: BTreeMap<String, usize> = (SmellKind::ALL.iter())
            .map(|k| (k.as_str().to_string(), 0))
            .collect();
        for i in &items {
            *counts.entry(i.kind.as_str().to_string()).or_default() += 1;
        }
        SmellsResult {
            counts,
            total: items.len(),
            items,
        }
    }
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn severity(high: bool) -> SmellSeverity {
    if high {
        SmellSeverity::High
    } else {
        SmellSeverity::Medium
    }
}

/// An item about one function: the target is its id.
fn fn_item(
    kind: SmellKind,
    severity: SmellSeverity,
    score: f64,
    f: &Function,
    reason: String,
    metrics: Value,
) -> SmellItem {
    SmellItem {
        kind,
        severity,
        score: round3(score),
        target: f.id.clone(),
        file: Some(f.file.clone()),
        line: Some(f.line),
        krate: Some(f.krate.clone()),
        reason,
        metrics,
    }
}

/// An item about something that is no single function (a module cycle, a global, a coupling).
fn item(kind: SmellKind, severity: SmellSeverity, score: f64, target: String) -> SmellItem {
    SmellItem {
        kind,
        severity,
        score: round3(score),
        target,
        file: None,
        line: None,
        krate: None,
        reason: String::new(),
        metrics: Value::Null,
    }
}

fn loop_hot_op(f: &Function) -> Option<SmellItem> {
    let mut ops = scan_loop_hot_ops(&f.code, f.line, &f.file);
    ops.sort_by_key(|o| (std::cmp::Reverse(o.loop_depth), o.line));
    let best = ops.first()?;
    let of = |kind: &'static str| ops.iter().filter(move |o| o.kind == kind);
    let [alloc, lock, io] = ["alloc", "lock", "io"].map(|kind| of(kind).count());
    let weight = |kind: &str| if kind == "alloc" { 1.0 } else { 3.0 };
    let score = ops.iter().map(|o| f64::from(o.loop_depth) * weight(o.kind));
    let named: Vec<String> = ["alloc", "lock", "io"]
        .iter()
        .filter_map(|&kind| {
            let names: BTreeSet<&str> = of(kind).map(|o| o.op).collect();
            let names: Vec<&str> = names.into_iter().collect();
            (!names.is_empty()).then(|| format!("{kind}: {}", names.join(", ")))
        })
        .collect();
    let listed: Vec<Value> = (ops.iter().take(10))
        .map(|o| json!({"kind": o.kind, "op": o.op, "line": o.line, "loopDepth": o.loop_depth}))
        .collect();
    let item = fn_item(
        SmellKind::LoopHotOp,
        severity(best.loop_depth >= 2 || lock + io > 0),
        score.sum(),
        f,
        format!(
            "loop depth {} contains {} hot op{} ({})",
            best.loop_depth,
            ops.len(),
            if ops.len() == 1 { "" } else { "s" },
            named.join("; ")
        ),
        json!({"maxLoopDepth": best.loop_depth, "count": ops.len(),
            "byKind": {"alloc": alloc, "lock": lock, "io": io}, "ops": listed}),
    );
    Some(SmellItem {
        line: Some(best.line),
        ..item
    })
}

struct Cx<'v, 'a> {
    atlas: &'v Atlas,
    view: &'v View<'a>,
    metrics: &'v StaticMetricsIndex,
    prefix: String,
    krate: Option<&'v str>,
}

impl<'a> Cx<'_, 'a> {
    fn in_scope(&self, f: &Function) -> bool {
        self.krate.is_none_or(|k| f.krate == k)
            && (self.prefix.is_empty() || norm_path(&f.file).starts_with(&*self.prefix))
    }

    fn function(&self, id: &str) -> Option<&'a Function> {
        self.view.snapshot.functions.get(id).copied()
    }

    /// Whether one of the functions `ids` is in scope; true for any list when no scope is set.
    fn any_in_scope(&self, ids: &[String]) -> bool {
        (self.prefix.is_empty() && self.krate.is_none())
            || (ids.iter()).any(|id| self.function(id).is_some_and(|f| self.in_scope(f)))
    }

    fn measure(&self, f: &Function) -> StaticMetrics {
        let cached = self.metrics.by_id.get(f.id.as_str()).copied();
        cached.unwrap_or_else(|| StaticMetrics::of(f))
    }

    /// The functions in scope with their metrics, in snapshot order.
    fn scoped(&self) -> impl Iterator<Item = (&'a Function, StaticMetrics)> + '_ {
        let all = self.view.snapshot.functions.values().copied();
        all.filter(|f| self.in_scope(f))
            .map(|f| (f, self.measure(f)))
    }

    fn god_functions(&self, out: &mut Vec<SmellItem>) {
        for (f, m) in self.scoped() {
            let (lines, cyc, nest, fan_out) = (m.lines, m.cyclomatic, m.max_nesting, m.fan_out);
            let god = lines >= 120
                || cyc >= 20
                || (nest >= 6 && lines >= 40)
                || (fan_out >= 15 && lines >= 60);
            if !god {
                continue;
            }
            let score = f64::from(lines) / 120.0
                + f64::from(cyc) / 20.0
                + f64::from(nest) / 6.0
                + f64::from(fan_out) / 15.0;
            out.push(fn_item(
                SmellKind::GodFunction,
                severity(lines >= 250 || cyc >= 40 || nest >= 8),
                score,
                f,
                format!("lines={lines}, cyclomatic={cyc}, maxNesting={nest}, fanOut={fan_out}"),
                json!({"lines": lines, "cyclomatic": cyc, "maxNesting": nest, "params": m.params,
                    "fanIn": m.fan_in, "fanOut": fan_out}),
            ));
        }
    }

    /// A direct call written inside a loop, to a function that loops itself or calls itself: the
    /// loops multiply, and neither body shows it alone. The item is the caller, at the call.
    fn nested_loops(&self, out: &mut Vec<SmellItem>) {
        let edges = || self.view.snapshot.edges.values().flatten();
        let recursive: BTreeSet<&str> = (edges().filter(|e| e.from == e.to))
            .map(|e| e.to.as_str())
            .collect();
        let mut found = Vec::new();
        for e in edges().filter(|e| e.kind == EdgeKind::Call && e.conf.is_none()) {
            let sites = e.sites.iter().flatten();
            let deepest = sites.filter_map(|s| Some((s.loop_depth?, std::cmp::Reverse(s.line))));
            let (Some((outer, line)), Some(caller), Some(callee)) =
                (deepest.max(), self.function(&e.from), self.function(&e.to))
            else {
                continue;
            };
            let recursion = u32::from(recursive.contains(callee.id.as_str()));
            let inner = self.measure(callee).loop_depth.max(recursion);
            if inner > 0 && self.in_scope(caller) {
                found.push((caller, callee, outer, inner, line.0));
            }
        }
        found.sort_by_key(|&(caller, callee, ..)| (&caller.id, &callee.id));
        for (caller, callee, outer, inner, line) in found {
            let item = fn_item(
                SmellKind::NestedLoop,
                severity(outer + inner >= 3),
                f64::from(outer + inner),
                caller,
                format!(
                    "{} at loop depth {outer} calls {}, loop depth {inner}",
                    caller.name, callee.name
                ),
                json!({"callerLoopDepth": outer, "calleeLoopDepth": inner, "callee": callee.id,
                    "callLine": line}),
            );
            out.push(SmellItem {
                line: Some(line),
                ..item
            });
        }
    }

    /// Heap allocations, locks and blocking file I/O written inside a loop of the function's own
    /// body: one item per function, at the deepest (then the first) of them.
    fn loop_hot_ops(&self, out: &mut Vec<SmellItem>) {
        let functions = self.view.snapshot.functions.values().copied();
        let looping: Vec<&Function> = functions
            .filter(|f| self.in_scope(f) && !self.metrics.loopless.contains(f.id.as_str()))
            .collect();
        out.extend(map_functions(&looping, loop_hot_op).into_iter().flatten());
    }

    fn hubs(&self, out: &mut Vec<SmellItem>) {
        for (f, m) in self.scoped() {
            if m.fan_in < 10 {
                continue;
            }
            let (mut files, mut crates) = (FxHashSet::default(), FxHashSet::default());
            let graph = &self.view.graph;
            let into = graph
                .node(&f.id)
                .into_iter()
                .flat_map(|n| graph.arcs_into(n));
            for (from, ..) in into {
                // a node that is no function has no file
                if let Some((_, c)) = self.view.snapshot.functions.get_index(from as usize) {
                    files.insert(norm_path(&c.file));
                    crates.insert(c.krate.as_str());
                }
            }
            let (fan_in, files, crates) = (m.fan_in, files.len(), crates.len());
            if fan_in < 15 && files < 5 {
                continue;
            }
            let mut metrics = json!({"fanIn": fan_in, "fanOut": m.fan_out, "callerFiles": files,
                "callerCrates": crates});
            // an accessor or an empty destructor that everything calls is no domain hub
            let trivial_leaf = m.fan_out == 0 && f.sem_lines.unwrap_or(m.lines) <= 5;
            let severity = if trivial_leaf {
                metrics["trivialLeaf"] = json!(true);
                SmellSeverity::Low
            } else {
                severity(fan_in >= 50 || files >= 15)
            };
            out.push(fn_item(
                SmellKind::Hub,
                severity,
                f64::from(fan_in) + files as f64 * 2.0,
                f,
                format!("fanIn={fan_in}, callerFiles={files}, callerCrates={crates}"),
                metrics,
            ));
        }
    }

    /// Cycles between modules, a module being the directory of a function's file (its crate for
    /// a file without one).
    fn module_cycles(&self, out: &mut Vec<SmellItem>) {
        let module = |f: &Function| match norm_path(&f.file).rsplit_once('/') {
            Some((dir, _)) if !dir.is_empty() => dir.to_string(),
            _ => f.krate.clone(),
        };
        let functions = &self.view.snapshot.functions;
        let of_fn: Vec<String> = functions.values().map(|f| module(f)).collect();
        let names: Vec<&str> = (of_fn.iter().map(String::as_str))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let number = |id: &str| {
            let name = &of_fn[functions.get_index_of(id)?];
            names.binary_search(&name.as_str()).ok()
        };
        let mut scoped = vec![false; names.len()];
        for &f in functions.values().filter(|f| self.in_scope(f)) {
            scoped[number(&f.id).unwrap_or_default()] = true;
        }
        let mut edges: BTreeMap<(usize, usize), usize> = BTreeMap::new();
        for e in self.view.snapshot.edges.values().flatten() {
            if let (Some(a), Some(b)) = (number(&e.from), number(&e.to))
                && a != b
            {
                *edges.entry((a, b)).or_default() += 1;
            }
        }
        let mut adj = vec![Vec::new(); names.len()];
        for &(a, b) in edges.keys() {
            adj[a].push(b);
        }
        for mut scc in tarjan(&adj) {
            if scc.len() < 2 || !scc.iter().any(|&m| scoped[m]) {
                continue;
            }
            scc.sort_unstable();
            let inside: Vec<(&str, &str, usize)> = (edges.iter())
                .filter(|((a, b), _)| scc.contains(a) && scc.contains(b))
                .map(|(&(a, b), &n)| (names[a], names[b], n))
                .collect();
            let edge_count: usize = inside.iter().map(|e| e.2).sum();
            let modules: Vec<&str> = scc.iter().map(|&m| names[m]).collect();
            let target = if modules.len() <= 4 {
                modules.join(" <-> ")
            } else {
                let first = modules[..3].join(" <-> ");
                format!("{first} <-> ... ({} modules)", modules.len())
            };
            let sample: Vec<Value> = (inside.iter().take(10))
                .map(|(from, to, n)| json!({"from": from, "to": to, "edges": n}))
                .collect();
            out.push(SmellItem {
                reason: format!("modules={}, edges={edge_count}", modules.len()),
                metrics: json!({"moduleCount": modules.len(), "edgeCount": edge_count,
                    "modules": modules, "sampleEdges": sample}),
                ..item(
                    SmellKind::ModuleCycle,
                    severity(modules.len() >= 4 || edge_count >= 10),
                    modules.len() as f64 * 10.0 + edge_count as f64,
                    target,
                )
            });
        }
    }

    /// Functions of 15 lines or more (10 active lines where `semLines` counts them, so a stub
    /// under a long inactive `#if` is none) with the same `semHash` (or `hash` where there is
    /// none) at two or more places; one place compiled into several targets counts once.
    fn duplicates(&self, out: &mut Vec<SmellItem>) {
        /// The function, its lines, its active lines.
        type Member<'f> = (&'f Function, u32, u32);
        let mut groups: BTreeMap<(&str, &str), Vec<Member>> = BTreeMap::new();
        for &f in self.view.snapshot.functions.values() {
            let lines = self.measure(f).lines;
            let (key, active, least) = match (f.sem_hash.as_deref(), f.sem_lines) {
                (Some(h), Some(active)) => (("semHash", h), active, 10),
                (Some(h), None) => (("semHash", h), lines, 15),
                (None, _) => (("hash", f.hash.as_str()), lines, 15),
            };
            if active >= least && !key.1.is_empty() {
                groups.entry(key).or_default().push((f, lines, active));
            }
        }
        for ((hash_kind, hash), mut members) in groups {
            if !members.iter().any(|(f, ..)| self.in_scope(f)) {
                continue;
            }
            members.sort_by_key(|(f, ..)| (&f.file, f.line, &f.id));
            members.dedup_by_key(|(f, ..)| (&f.file, f.line));
            let (count, first) = (members.len(), members[0].0);
            if count < 2 {
                continue;
            }
            let max_lines = members.iter().map(|m| m.1).max().unwrap_or_default();
            let max_active = members.iter().map(|m| m.2).max().unwrap_or_default();
            let listed: Vec<Value> = (members.iter().take(20))
                .map(|(f, ..)| json!({"id": f.id, "file": f.file, "line": f.line}))
                .collect();
            let mut metrics = json!({"hashKind": hash_kind, "hash": hash, "count": count,
                "lines": max_lines, "functions": listed});
            if members.iter().any(|(f, ..)| f.sem_lines.is_some()) {
                metrics["activeLines"] = json!(max_active);
            }
            if count > 20 {
                metrics["totalFunctions"] = json!(count);
            }
            out.push(SmellItem {
                target: format!("{hash_kind}:{hash}"),
                ..fn_item(
                    SmellKind::Duplicate,
                    severity(count >= 4 || max_active >= 50),
                    count as f64 * f64::from(max_active),
                    first,
                    format!("count={count}, lines={max_lines}, hashKind={hash_kind}"),
                    metrics,
                )
            });
        }
    }

    /// Functions that no command, no library trait and, where the atlas lists tests, no test
    /// reaches. Without a test list the test roots are unknown and the reason says so.
    fn unreached(&self, out: &mut Vec<SmellItem>) {
        if self.atlas.repo.library == Some(true) && self.view.snapshot.commands.is_empty() {
            return;
        }
        let snapshot = &self.view.snapshot;
        let commands = snapshot.commands.len();
        let tests = match &snapshot.tests {
            Some(tests) => Some(tests.values().copied().collect::<Vec<_>>()),
            None => self.atlas.tests.as_ref().map(|t| t.iter().collect()),
        };
        let roots: Option<Vec<&str>> = tests.map(|tests| {
            let entries = tests.into_iter().flat_map(|t| t.entry.iter().flatten());
            entries.map(String::as_str).collect()
        });
        let (ids, reach) = match self.view.nowhere_reach(roots.as_deref(), Some(&[])) {
            NowhereReach::Complete { unreached, .. } => (unreached, "unreached"),
            NowhereReach::Unknown => (self.view.unreached().nowhere, "unknown"),
        };
        for f in ids.into_iter().filter_map(|id| self.function(id)) {
            if !self.in_scope(f) {
                continue;
            }
            let m = self.measure(f);
            let severity = if m.lines >= 80 {
                SmellSeverity::Medium
            } else {
                SmellSeverity::Low
            };
            out.push(fn_item(
                SmellKind::Unreached,
                severity,
                f64::from(m.lines) + f64::from(m.fan_out),
                f,
                format!(
                    "commands={commands}, nowhereReach={reach}, lines={}, fanIn={}",
                    m.lines, m.fan_in
                ),
                json!({"lines": m.lines, "fanIn": m.fan_in, "fanOut": m.fan_out,
                    "commandCount": commands, "reachKind": reach}),
            ));
        }
    }

    /// Globals that several functions share and at least one writes, from the reference index;
    /// without one, the couplings and the app variables with several handlers.
    fn global_state(&self, index: Option<&RefsIndex>, out: &mut Vec<SmellItem>) {
        let Some(refs) = &self.atlas.refs else {
            return self.shared_without_refs(out);
        };
        let built;
        let index = match index {
            Some(index) => index,
            None => {
                built = build_refs_index(self.atlas);
                &built
            }
        };
        let globals = refs.symbols.iter().enumerate();
        for (i, sym) in globals.filter(|(_, s)| s.kind == RefKind::Global) {
            let users: Vec<(&Function, u8)> = (index.by_sym.get(i).into_iter().flatten())
                .filter_map(|(id, access, _)| Some((self.function(id)?, *access)))
                .collect();
            let count = |bit: u8| users.iter().filter(|u| u.1 & bit != 0).count();
            let (readers, writers, total) = (count(1), count(2), users.len());
            if !((total >= 2 && writers >= 1) || writers >= 2) {
                continue;
            }
            let own_file = self.krate.is_none() && norm_path(&sym.file).starts_with(&*self.prefix);
            if !own_file && !users.iter().any(|(f, _)| self.in_scope(f)) {
                continue;
            }
            let writing = users.iter().filter(|u| u.1 & 2 != 0).take(10);
            let sample: Vec<&str> = writing.map(|(f, _)| f.id.as_str()).collect();
            out.push(SmellItem {
                file: Some(sym.file.clone()),
                line: Some(sym.line),
                reason: format!("writers={writers}, readers={readers}, total={total}"),
                metrics: json!({"source": "refs", "symbol": sym.symbol, "name": sym.name,
                    "readers": readers, "writers": writers, "total": total,
                    "writerSample": sample}),
                ..item(
                    SmellKind::GlobalState,
                    severity(writers >= 3 || (writers >= 2 && total >= 6)),
                    writers as f64 * 5.0 + total as f64,
                    sym.symbol.clone(),
                )
            });
        }
    }

    fn shared_without_refs(&self, out: &mut Vec<SmellItem>) {
        let couplings = self.atlas.couplings.iter().flatten();
        let app_vars = (self.atlas.surfaces.iter().flatten()).filter(|s| s.kind == "app_var");
        let shared = couplings
            .map(|c| ("couplings", &c.id, &c.label, &c.functions))
            .chain(app_vars.map(|s| ("app_var", &s.name, &s.name, &s.handlers)));
        for (source, target, name, functions) in shared {
            if functions.len() < 2 || !self.any_in_scope(functions) {
                continue;
            }
            let sample: Vec<&String> = functions.iter().take(10).collect();
            out.push(SmellItem {
                reason: format!("source={source}, functions={}", functions.len()),
                metrics: json!({"source": source, "name": name, "total": functions.len(),
                    "functions": sample}),
                ..item(
                    SmellKind::GlobalState,
                    SmellSeverity::Medium,
                    functions.len() as f64,
                    target.clone(),
                )
            });
        }
    }
}

/// Tarjan's strongly connected components of the graph `adj` (node -> sorted successors),
/// with a work list in place of recursion.
fn tarjan(adj: &[Vec<usize>]) -> Vec<Vec<usize>> {
    const UNSEEN: usize = usize::MAX;
    let n = adj.len();
    let (mut index, mut low, mut on_stack) = (vec![UNSEEN; n], vec![0; n], vec![false; n]);
    let (mut next, mut stack, mut out) = (0, Vec::new(), Vec::new());
    for root in 0..n {
        if index[root] != UNSEEN {
            continue;
        }
        let mut work = vec![(root, 0usize)];
        while let Some(top) = work.last_mut() {
            let (v, i) = *top;
            top.1 += 1;
            if i == 0 {
                (index[v], low[v]) = (next, next);
                next += 1;
                stack.push(v);
                on_stack[v] = true;
            }
            if let Some(&w) = adj[v].get(i) {
                if index[w] == UNSEEN {
                    work.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
                continue;
            }
            work.pop();
            if let Some(&(parent, _)) = work.last() {
                low[parent] = low[parent].min(low[v]);
            }
            if low[v] == index[v] {
                let mut scc = Vec::new();
                while let Some(w) = stack.pop() {
                    on_stack[w] = false;
                    scc.push(w);
                    if w == v {
                        break;
                    }
                }
                out.push(scc);
            }
        }
    }
    out
}
