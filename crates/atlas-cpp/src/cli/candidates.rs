use super::emit::emit;
use super::{
    AppPass, AppRoot, Branch, Cand, Cli11, FnCalls, FnRef, Graph, Inline, Lookup, Out, Step, Stmt,
    StmtKind, Word, WordCall,
};
use crate::parse::{At, Tu};
use crate::tables::{self};
use atlas_model::fx::{FxHashMap, FxHashSet};
use std::collections::BTreeSet;

/// A path of words leading to a word site.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Path {
    words: Vec<String>,
    /// an option's value (`ninja -t`): only a table makes commands below it
    option: bool,
    /// the word of `main` itself (one string is enough to make a command)
    direct: bool,
}

const PATH_WORDS: usize = 8;
const PATHS_MAX: usize = 64;
const ROUNDS: usize = 16;

/// A branch's chain: the function, the block, and the word compared.
type ChainKey = (usize, At, Word);

/// The graph's functions by key and by USR.
pub(super) struct Index<'a> {
    g: &'a Graph<'a>,
    by_key: FxHashMap<&'a FnRef, Vec<usize>>,
    by_usr: FxHashMap<&'a str, Vec<usize>>,
}

impl<'a> Index<'a> {
    pub(super) fn new(g: &'a Graph<'a>) -> Self {
        let mut by_key: FxHashMap<&FnRef, Vec<usize>> = FxHashMap::default();
        let mut by_usr: FxHashMap<&str, Vec<usize>> = FxHashMap::default();
        for (i, k) in g.keys.iter().enumerate() {
            by_key.entry(k).or_default().push(i);
            by_usr.entry(k.usr.as_str()).or_default().push(i);
        }
        Self { g, by_key, by_usr }
    }

    /// The function with this key in `unit`, if it is in the graph.
    fn function(&self, f: &FnRef, unit: usize) -> Option<usize> {
        let list = self.by_key.get(f)?;
        let picked = match list.as_slice() {
            [one] => *one,
            many => many
                .iter()
                .copied()
                .find(|&i| self.g.units.get(i).is_some_and(|u| u.contains(&unit)))
                .unwrap_or(many[0]),
        };
        self.g.graph[picked].then_some(picked)
    }

    /// The definition of a USR nearest a function (`crate::pick_definition`), else the first.
    pub(super) fn resolve(&self, usr: &str, near: Option<usize>) -> Option<usize> {
        let g = self.g;
        let list = self.by_usr.get(usr)?;
        let Some(near) = near else {
            return list.first().copied();
        };
        let near = crate::Near {
            file: Some(&g.keys[near].file),
            unit: None,
            target: Some(g.target_of[near]),
        };
        let (file, owners) = (|i: usize| g.keys[i].file.as_str(), |i| vec![g.target_of[i]]);
        crate::pick_definition(list, &near, g.linked, file, |_| &[], owners)
    }

    /// The executable's name for function `f`: its own `main`'s, the only one in its target or
    /// its file, or the only one there is.
    fn bin_of(&self, f: usize) -> Option<String> {
        let g = self.g;
        if let Some((_, l)) = g.bins.iter().find(|(m, _)| *m == f) {
            return Some(l.clone());
        }
        let same: Vec<&(usize, String)> = g
            .bins
            .iter()
            .filter(|(m, _)| g.target_of[*m] == g.target_of[f])
            .collect();
        if let [one] = same.as_slice() {
            return Some(one.1.clone());
        }
        if let Some((_, l)) = g
            .bins
            .iter()
            .find(|(m, _)| g.keys[*m].file == g.keys[f].file)
        {
            return Some(l.clone());
        }
        match g.bins {
            [one] => Some(one.1.clone()),
            _ => None,
        }
    }

    /// The handler of a body, by the graph's functions.
    fn handler_of(&self, body: &[Stmt], near: usize) -> Option<usize> {
        let fns: Vec<Option<usize>> = body
            .iter()
            .map(|s| s.calls.iter().find_map(|u| self.resolve(u, Some(near))))
            .collect();
        pick_handler(body, &fns)
    }
}

/// The units' CLI facts once each (a function in a header is seen by every unit that includes
/// it), with the graph function each is in.
struct Seen<'a> {
    branches: Vec<(&'a Branch, usize)>,
    calls: Vec<(&'a WordCall, usize)>,
    lookups: Vec<(&'a Lookup, usize, usize)>,
    cli11: Vec<(&'a Cli11, usize)>,
    fn_calls: FxHashMap<usize, &'a FnCalls>,
    dispatched_by: FxHashMap<usize, BTreeSet<String>>,
}

impl<'a> Seen<'a> {
    fn gather(tus: &'a [Tu], ix: &Index) -> Self {
        let mut branches: Vec<(&Branch, usize)> = Vec::new();
        let mut calls: Vec<(&WordCall, usize)> = Vec::new();
        let mut lookups: Vec<(&Lookup, usize, usize)> = Vec::new();
        let mut cli11: Vec<(&Cli11, usize)> = Vec::new();
        let mut fn_calls: FxHashMap<usize, &FnCalls> = FxHashMap::default();
        let mut seen_b = FxHashSet::default();
        let mut seen_c = FxHashSet::default();
        let mut seen_l = FxHashSet::default();
        let mut seen_x = FxHashSet::default();
        for (ui, tu) in tus.iter().enumerate() {
            let f = &tu.cli;
            for b in &f.branches {
                if let Some(i) = ix.function(&b.func, ui)
                    && seen_b.insert((i, b.at))
                {
                    branches.push((b, i));
                }
            }
            for c in &f.calls {
                if let Some(i) = ix.function(f.owner(c.func), ui)
                    && seen_c.insert((i, c.callee.as_str(), c.arg, &c.word, c.branch))
                {
                    calls.push((c, i));
                }
            }
            for l in &f.lookups {
                if let Some(i) = ix.function(&l.func, ui)
                    && seen_l.insert((i, l.table.clone(), l.at))
                {
                    lookups.push((l, i, ui));
                }
            }
            for x in &f.cli11 {
                if let Some(i) = ix.function(&x.func, ui)
                    && seen_x.insert((i, x.at, x.path.clone()))
                {
                    cli11.push((x, i));
                }
            }
            for fc in &f.fn_calls {
                if let Some(i) = ix.function(&fc.func, ui) {
                    fn_calls.entry(i).or_insert(fc);
                }
            }
        }
        let dispatched_by = if lookups.iter().any(|(l, _, _)| l.external) {
            Self::dispatches(tus, ix)
        } else {
            FxHashMap::default()
        };
        Self {
            dispatched_by,
            branches,
            calls,
            lookups,
            cli11,
            fn_calls,
        }
    }

    fn dispatches(tus: &[Tu], ix: &Index) -> FxHashMap<usize, BTreeSet<String>> {
        let mut dispatched_by = FxHashMap::<usize, BTreeSet<String>>::default();
        let mut calls_from = FxHashMap::<usize, Vec<usize>>::default();
        let mut dispatches = FxHashMap::<usize, Vec<usize>>::default();
        for (ui, tu) in tus.iter().enumerate() {
            for (owner, lookup) in &tu.cli.dispatches {
                if let Some(f) = ix.function(owner, ui)
                    && let Some(to) = ix.resolve(lookup, Some(f))
                {
                    dispatches.entry(f).or_default().push(to);
                }
            }
            for c in &tu.indirect.calls {
                if let Some(f) = ix.function(tu.indirect.owner(c.owner), ui)
                    && let Some(to) = ix.resolve(&c.usr, Some(f))
                {
                    calls_from.entry(f).or_default().push(to);
                }
            }
        }
        for (main, bin) in ix.g.bins {
            let mut work = vec![*main];
            let mut seen = FxHashSet::default();
            while let Some(f) = work.pop() {
                if seen.insert(f) {
                    work.extend(calls_from.get(&f).into_iter().flatten());
                    for lookup in dispatches.get(&f).into_iter().flatten() {
                        dispatched_by
                            .entry(*lookup)
                            .or_default()
                            .insert(bin.clone());
                    }
                }
            }
        }
        dispatched_by
    }

    /// Whether function `i` calls a repository function after `end`.
    fn after_calls(&self, ix: &Index, i: usize, end: At) -> bool {
        self.fn_calls.get(&i).is_some_and(|fc| {
            fc.calls
                .iter()
                .any(|(at, u)| *at > end && ix.resolve(u, Some(i)).is_some())
        })
    }

    /// Chains: the branches of one function comparing one word in one block, with their words
    /// and the end of the chain's last statement.
    fn chains(&self) -> FxHashMap<ChainKey, (BTreeSet<String>, At)> {
        let mut chains: FxHashMap<ChainKey, (BTreeSet<String>, At)> = FxHashMap::default();
        for (b, i) in &self.branches {
            let c = chains
                .entry((*i, b.block, b.word.clone()))
                .or_insert_with(|| (BTreeSet::new(), b.top_end));
            c.0.extend(b.literals.iter().filter(|l| !is_option(l)).cloned());
            if b.top_end > c.1 {
                c.1 = b.top_end;
            }
        }
        chains
    }
}

/// The paths found so far: of each handler, and of each function parameter given a word.
#[derive(Default)]
struct Known {
    handler: FxHashMap<usize, BTreeSet<Path>>,
    param: FxHashMap<(usize, u32), BTreeSet<Path>>,
}

impl Known {
    /// The paths that lead to word `w` in function `f`.
    fn word_paths(&self, ix: &Index, f: usize, w: &Word) -> Vec<Path> {
        let top = |words: Vec<String>, option: bool| Path {
            words,
            option,
            direct: true,
        };
        match w {
            Word::Argv => ix
                .bin_of(f)
                .map(|b| top(vec![b], false))
                .into_iter()
                .collect(),
            // its path comes with the branch (the words before it)
            Word::ArgvAt(_) => Vec::new(),
            Word::Argv0 => vec![top(Vec::new(), false)],
            Word::Positional(p) => p
                .clone()
                .or_else(|| ix.bin_of(f))
                .map(|b| top(vec![b], false))
                .into_iter()
                .collect(),
            Word::Optarg(o) => ix
                .bin_of(f)
                .map(|b| top(vec![b, o.clone()], true))
                .into_iter()
                .collect(),
            Word::Param(k) => {
                let mut out: BTreeSet<Path> = BTreeSet::new();
                for p in self.param.get(&(f, *k)).into_iter().flatten() {
                    out.insert(Path {
                        direct: false,
                        ..p.clone()
                    });
                }
                for p in self.handler.get(&f).into_iter().flatten() {
                    out.insert(p.clone());
                }
                out.into_iter().collect()
            }
        }
    }

    /// Words passed down: a call gives its callee's parameter the paths of the word it passes.
    /// Returns whether a parameter got a new path.
    fn pass_words(&mut self, ix: &Index, seen: &Seen) -> bool {
        let mut grew = false;
        for (c, f) in &seen.calls {
            if c.branch.is_some() {
                continue;
            }
            let Some(to) = ix.resolve(&c.callee, Some(*f)) else {
                continue;
            };
            for p in self.word_paths(ix, *f, &c.word) {
                let set = self.param.entry((to, c.arg)).or_default();
                if set.len() < PATHS_MAX && set.insert(p) {
                    grew = true;
                }
            }
        }
        grew
    }

    /// The candidates' paths become their handlers' paths. Returns whether a handler got a
    /// new path.
    fn add_handlers(&mut self, cands: &[Cand]) -> bool {
        let mut grew = false;
        for c in cands {
            if let Some(r) = c.root {
                let set = self.handler.entry(r).or_default();
                let p = Path {
                    words: c.words.clone(),
                    option: false,
                    direct: false,
                };
                if set.len() < PATHS_MAX && set.insert(p) {
                    grew = true;
                }
            }
        }
        grew
    }

    fn branch_paths(&self, ix: &Index, f: usize, b: &Branch) -> Vec<Path> {
        match b.word {
            Word::ArgvAt(n) if b.prefix.len() + 1 == n as usize => ix
                .bin_of(f)
                .map(|bin| Path {
                    words: std::iter::once(bin)
                        .chain(b.prefix.iter().cloned())
                        .collect(),
                    option: false,
                    direct: true,
                })
                .into_iter()
                .collect(),
            Word::ArgvAt(_) => Vec::new(),
            _ => self.word_paths(ix, f, &b.word),
        }
    }
}

/// Commands of the branches comparing a word with string literals.
fn branch_cands(
    ix: &Index,
    seen: &Seen,
    chains: &FxHashMap<ChainKey, (BTreeSet<String>, At)>,
    known: &Known,
    cands: &mut Vec<Cand>,
    inline: &mut Vec<Inline>,
) {
    for (b, f) in &seen.branches {
        let (lits, end) = &chains[&(*f, b.block, b.word.clone())];
        let h = ix.handler_of(&b.body, *f);
        let falls = !b.ends && seen.after_calls(ix, *f, *end);
        let paths = known.branch_paths(ix, *f, b);
        for p in paths {
            if p.option || (!p.direct && lits.len() < 2) || p.words.len() >= PATH_WORDS {
                continue;
            }
            for l in b.literals.iter().filter(|l| !is_option(l)) {
                let mut words = p.words.clone();
                words.push(l.clone());
                match h {
                    Some(h) if !falls => cands.push(Cand {
                        words,
                        root: Some(h),
                        file: b.func.file.clone(),
                        line: b.at.line,
                        desc: None,
                        guarded: b.guarded,
                    }),
                    None if b.ends => {
                        inline.push((words, b.func.file.clone(), b.at.line, b.guarded))
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Commands of the tables a word is looked up in: one per entry.
fn table_cands(
    ix: &Index,
    seen: &Seen,
    tables: &[tables::TableInfo],
    known: &Known,
    cands: &mut Vec<Cand>,
) {
    let g = ix.g;
    for (l, f, unit) in &seen.lookups {
        // tables sharing the USR (a C global's name): the one in the unit, the lookup's target or
        // one it links (by the entries' functions), then one the function names
        let mut same: Vec<usize> = (0..tables.len())
            .filter(|&i| tables[i].usr == l.table)
            .collect();
        same.sort_by_key(|&i| !tables[i].used_by.contains(f));
        let near = crate::Near {
            file: None,
            unit: Some(*unit),
            target: Some(g.target_of[*f]),
        };
        let owners = |i: usize| -> Vec<usize> {
            tables[i]
                .entries
                .iter()
                .map(|e| g.target_of[e.func])
                .collect()
        };
        let file = |i: usize| tables[i].file.as_str();
        let units = |i: usize| tables[i].units.as_slice();
        let picked = crate::pick_definition(&same, &near, g.linked, file, units, owners);
        let Some(t) = picked.map(|i| &tables[i]) else {
            continue;
        };
        let paths = if l.external {
            seen.dispatched_by
                .get(f)
                .into_iter()
                .flatten()
                .map(|bin| Path {
                    words: vec![bin.clone()],
                    option: false,
                    direct: true,
                })
                .collect()
        } else {
            known.word_paths(ix, *f, &l.word)
        };
        for p in paths {
            if p.words.len() >= PATH_WORDS {
                continue;
            }
            for e in &t.entries {
                let mut words = p.words.clone();
                words.push(e.name.clone());
                cands.push(Cand {
                    words,
                    root: Some(e.func),
                    file: e.file.clone(),
                    line: e.line,
                    desc: e.desc.clone(),
                    guarded: l.guarded,
                });
            }
        }
    }
}

/// Commands of CLI11's subcommands.
fn cli11_cands(
    ix: &Index,
    seen: &Seen,
    apps: &AppPaths,
    cands: &mut Vec<Cand>,
    inline: &mut Vec<Inline>,
) {
    let resolve = |usr: &str, near: Option<usize>| ix.resolve(usr, near);
    let bin_of = |f: usize| ix.bin_of(f);
    for (x, f) in &seen.cli11 {
        let h = x
            .handler
            .as_deref()
            .and_then(|u| ix.resolve(u, Some(*f)))
            .or_else(|| ix.handler_of(&x.body, *f));
        for words in apps.expand(*f, &x.root, &x.path, &resolve, &bin_of) {
            if words.len() > PATH_WORDS {
                continue;
            }
            match h {
                Some(h) => cands.push(Cand {
                    words,
                    root: Some(h),
                    file: x.func.file.clone(),
                    line: x.at.line,
                    desc: x.desc.clone(),
                    guarded: false,
                }),
                None if x.ends => inline.push((words, x.func.file.clone(), x.at.line, false)),
                None => {}
            }
        }
    }
}

/// The candidate commands and inline handlers of the last round: each round passes words down
/// and adds the paths of the commands found to their handlers, until no path is new.
fn find_cands(
    ix: &Index,
    seen: &Seen,
    tables: &[tables::TableInfo],
    apps: &AppPaths,
) -> (Vec<Cand>, Vec<Inline>) {
    let chains = seen.chains();
    let mut known = Known::default();
    let mut cands: Vec<Cand> = Vec::new();
    let mut inline: Vec<Inline> = Vec::new();
    for _ in 0..ROUNDS {
        cands.clear();
        inline.clear();
        let mut grew = known.pass_words(ix, seen);
        branch_cands(ix, seen, &chains, &known, &mut cands, &mut inline);
        table_cands(ix, seen, tables, &known, &mut cands);
        cli11_cands(ix, seen, apps, &mut cands, &mut inline);
        if known.add_handlers(&cands) {
            grew = true;
        }
        if !grew {
            break;
        }
    }
    (cands, inline)
}

/// The CLI commands of the units' facts.
pub(crate) fn commands(g: &Graph, tus: &[Tu]) -> Out {
    let ix = Index::new(g);
    let function = |f: &FnRef, unit: usize| ix.function(f, unit);
    let resolve = |usr: &str, near: Option<usize>| ix.resolve(usr, near);
    let bin_of = |f: usize| ix.bin_of(f);
    let seen = Seen::gather(tus, &ix);
    let tables = tables::resolve(tus, &function, &resolve);
    let apps = AppPaths::new(tus, &function, &resolve, &bin_of);
    let (cands, inline) = find_cands(&ix, &seen, &tables, &apps);
    emit(g, &cands, &inline)
}

/// CLI11 paths across functions (C3-5): the paths each app parameter gets from its callers and
/// the subcommands functions return below a parameter.
struct AppPaths {
    params: FxHashMap<(usize, u32), BTreeSet<Vec<String>>>,
    rets: FxHashMap<usize, Vec<(u32, Vec<Step>)>>,
}

type Resolve<'a> = dyn Fn(&str, Option<usize>) -> Option<usize> + 'a;
type BinOf<'a> = dyn Fn(usize) -> Option<String> + 'a;

impl AppPaths {
    fn new(
        tus: &[Tu],
        function: &dyn Fn(&FnRef, usize) -> Option<usize>,
        resolve: &Resolve,
        bin_of: &BinOf,
    ) -> Self {
        let mut a = Self {
            params: FxHashMap::default(),
            rets: FxHashMap::default(),
        };
        let mut passes: Vec<(&AppPass, usize)> = Vec::new();
        for (ui, tu) in tus.iter().enumerate() {
            for r in &tu.cli.app_rets {
                if let Some(f) = function(&r.func, ui) {
                    let list = a.rets.entry(f).or_default();
                    if !list.iter().any(|x| x.0 == r.param && x.1 == r.path) {
                        list.push((r.param, r.path.clone()));
                    }
                }
            }
            for p in &tu.cli.app_passes {
                if let Some(f) = function(&p.func, ui)
                    && !passes.iter().any(|(q, g)| *g == f && *q == p)
                {
                    passes.push((p, f));
                }
            }
        }
        for _ in 0..ROUNDS {
            let mut grew = false;
            for (p, f) in &passes {
                let Some(to) = resolve(&p.callee, Some(*f)) else {
                    continue;
                };
                for path in a.expand(*f, &p.root, &p.path, resolve, bin_of) {
                    let set = a.params.entry((to, p.arg)).or_default();
                    if set.len() < PATHS_MAX && path.len() <= PATH_WORDS && set.insert(path) {
                        grew = true;
                    }
                }
            }
            if !grew {
                break;
            }
        }
        a
    }

    /// The whole paths (program name first) of a node of function `f`.
    fn expand(
        &self,
        f: usize,
        root: &AppRoot,
        path: &[Step],
        resolve: &Resolve,
        bin_of: &BinOf,
    ) -> Vec<Vec<String>> {
        let bases: Vec<Vec<String>> = match root {
            AppRoot::Program(p) => p
                .clone()
                .or_else(|| bin_of(f))
                .map(|b| vec![b])
                .into_iter()
                .collect(),
            AppRoot::Param(k) => self
                .params
                .get(&(f, *k))
                .map(|s| s.iter().cloned().collect())
                .unwrap_or_default(),
        };
        self.below(f, bases, path, resolve, 0)
    }

    fn below(
        &self,
        f: usize,
        mut paths: Vec<Vec<String>>,
        steps: &[Step],
        resolve: &Resolve,
        depth: usize,
    ) -> Vec<Vec<String>> {
        if depth > 8 {
            return Vec::new();
        }
        for s in steps {
            match s {
                Step::Name(n) => {
                    for p in &mut paths {
                        p.push(n.clone());
                    }
                }
                Step::Ret { callee, arg } => {
                    let Some(c) = resolve(callee, Some(f)) else {
                        return Vec::new();
                    };
                    let mut next = Vec::new();
                    for (param, tail) in self.rets.get(&c).into_iter().flatten() {
                        if param == arg {
                            next.extend(self.below(c, paths.clone(), tail, resolve, depth + 1));
                        }
                    }
                    paths = next;
                }
            }
            paths.truncate(PATHS_MAX);
        }
        paths
    }
}

fn is_option(s: &str) -> bool {
    s.starts_with('-')
}

/// The function a branch body hands its work to, by the rules of BUILD-GUIDE 2.2 for a Rust arm:
/// one statement gives its first repository function; else the returned value's call (directly or
/// through a declaration it reads); else the one function of the statements whose value is
/// dropped; else the one declaration's, when nothing else calls the repository. A last statement
/// that chooses among calls of its own (`if (x) return a(); else return b();`) is in place.
fn pick_handler(body: &[Stmt], fns: &[Option<usize>]) -> Option<usize> {
    let last = body.len().checked_sub(1)?;
    if body.len() == 1 && body[0].kind != StmtKind::Other {
        return fns[0];
    }
    let s = &body[last];
    if s.kind == StmtKind::Value {
        if fns[last].is_some() {
            return fns[last];
        }
        let from: FxHashSet<usize> = (0..last)
            .filter(|&k| {
                body[k].kind == StmtKind::Let && body[k].binds.iter().any(|b| s.uses.contains(b))
            })
            .filter_map(|k| fns[k])
            .collect();
        if from.len() == 1 {
            return from.into_iter().next();
        }
    }
    if s.kind == StmtKind::Other && s.returns && fns[last].is_some() {
        return None;
    }
    let dropped: FxHashSet<usize> = (0..body.len())
        .filter(|&k| body[k].kind == StmtKind::Dropped)
        .filter_map(|k| fns[k])
        .collect();
    if !dropped.is_empty() {
        return (dropped.len() == 1)
            .then(|| dropped.into_iter().next())
            .flatten();
    }
    let lets: Vec<usize> = (0..body.len())
        .filter(|&k| body[k].kind == StmtKind::Let)
        .filter_map(|k| fns[k])
        .collect();
    let others = (0..body.len()).any(|k| body[k].kind != StmtKind::Let && fns[k].is_some());
    match lets.as_slice() {
        [one] if !others => Some(*one),
        _ => None,
    }
}
