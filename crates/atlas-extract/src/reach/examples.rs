use super::{ExampleDocs, docs::is_example_target};
use crate::ids::BySymbol;
use crate::index::{Range, Sym};
use crate::symbol::{Desc, Symbol};
use crate::{
    Ctx, Input, LIB_KINDS, Role, Site, closest_function, index_by_symbol, indexed_function,
    is_test_attr, source, syntax, through_crate, trait_key, workspace, workspace_trait_method,
};

use std::collections::{HashMap, HashSet};

fn is_cfg_test(attrs: &str) -> bool {
    let ctx = crate::cfg::CfgContext {
        test: false,
        features: None,
        target: None,
    };
    crate::cfg::CfgExpr::all(crate::cfg::parse_attrs_str(attrs)).eval(&ctx)
        == crate::cfg::Tri::False
}

/// What example root collection found.
pub(crate) struct ExampleRoots {
    pub example_targets: usize,
    pub roots: Option<Vec<String>>,
    pub missing: Vec<String>,
}

struct ExDef {
    symbol: Sym,
    sym: Symbol,
    doc: usize,
    range: Range,
}

#[derive(Clone, Copy)]
enum ExEdge {
    Ex(usize),
    Graph(usize),
    TestOnly(usize),
}

/// Packages an example in `pkg_idx` can link against: itself plus transitive normal dependencies
/// starting from its normal and dev dependencies. `None` when workspace dependency info is unknown.
fn example_linkable(ws: &workspace::Workspace, pkg_idx: usize) -> Option<HashSet<&str>> {
    let deps: HashMap<&str, &Vec<String>> = ws
        .packages
        .iter()
        .map(|p| Some((p.name.as_str(), p.deps.as_ref()?)))
        .collect::<Option<_>>()?;
    let pkg = &ws.packages[pkg_idx];
    let mut seen: HashSet<&str> = HashSet::from([pkg.name.as_str()]);
    let mut stack: Vec<&str> = vec![pkg.name.as_str()];
    if let Some(dev) = &pkg.dev_deps {
        for d in dev {
            if seen.insert(d.as_str()) {
                stack.push(d.as_str());
            }
        }
    }
    while let Some(n) = stack.pop() {
        for d in deps.get(n).into_iter().flat_map(|v| v.iter()) {
            if seen.insert(d.as_str()) {
                stack.push(d.as_str());
            }
        }
    }
    Some(seen)
}

/// Resolves a reference inside an example document when an example includes a shared normal
/// helper via `#[path = "..."] mod alias;` under a different module name than the normal target
/// gave it.
fn resolve_shared_alias(
    r_symbol: &str,
    links: &[(String, Vec<String>, usize)],
    ctx: &Ctx,
) -> Option<usize> {
    let r_sym = Symbol::parse(r_symbol)?;
    for (pkg, mod_path, shared_di) in links {
        if r_sym.package != *pkg || r_sym.descriptors.len() <= mod_path.len() {
            continue;
        }
        let prefix_matches = mod_path
            .iter()
            .zip(&r_sym.descriptors)
            .all(|(seg, desc)| matches!(desc, Desc::Namespace(ns) if ns == seg));
        if !prefix_matches {
            continue;
        }
        let tail = &r_sym.descriptors[mod_path.len()..];
        let mut hits = ctx.per_doc[*shared_di].iter().copied().filter(|&def_i| {
            let ds = &ctx.defs[def_i].sym.descriptors;
            ds.len() >= tail.len() && &ds[ds.len() - tail.len()..] == tail
        });
        let first = hits.next();
        if first.is_some() && hits.next().is_none() {
            return first;
        }
    }
    None
}

fn example_targets(input: &Input, example_docs: &ExampleDocs) -> (usize, Vec<usize>, Vec<String>) {
    let ws = input.workspace;
    let doc_by_path = super::document_paths(input);
    let mut example_targets = 0usize;
    let mut missing: Vec<String> = Vec::new();
    let mut active_roots = Vec::new();

    for pkg in &ws.packages {
        for t in pkg.targets.iter().filter(|t| is_example_target(t)) {
            let doc_opt = doc_by_path.get(t.src_path.as_str()).copied();
            if input.config.excluded(&t.src_path) {
                if !t.optional_feature || doc_opt.is_some() {
                    example_targets += 1;
                    missing.push(format!(
                        "example:{} (atlas.toml exclude로 제외됨)",
                        t.src_path
                    ));
                }
                continue;
            }
            match doc_opt {
                None => {
                    if !t.optional_feature {
                        example_targets += 1;
                        missing.push(format!("example:{} (SCIP 색인에 없음)", t.src_path));
                    }
                }
                Some(di) => {
                    example_targets += 1;
                    if example_docs.example_only[di] && !example_docs.sources.contains_key(&di) {
                        missing.push(format!("example:{} (소스를 읽지 못함)", t.src_path));
                    } else {
                        active_roots.push(di);
                    }
                }
            }
        }
    }

    (example_targets, active_roots, missing)
}

fn missing_helpers(input: &Input, example_docs: &ExampleDocs, missing: &mut Vec<String>) {
    let ix = input.index;
    // Any discovered example helper file present in SCIP whose source could not be read, or any
    // missing/excluded unconditional submodule of an example target, makes example root collection
    // incomplete.
    for (di, &is_ex) in example_docs.example_only.iter().enumerate() {
        if is_ex && !example_docs.sources.contains_key(&di) {
            let msg = format!("example:{} (소스를 읽지 못함)", ix.documents[di].path);
            if !missing.contains(&msg) {
                missing.push(msg);
            }
        }
    }
    for msg in &example_docs.missing_submodules {
        if !missing.contains(msg) {
            missing.push(msg.clone());
        }
    }
}

/// Collects the graph function entry IDs reached from Cargo `example` targets (via example helper
/// functions and `Role::TestOnly` helpers), and records any missing active example targets.
pub(crate) fn collect_example_roots(
    input: &Input,
    example_docs: &ExampleDocs,
    ctx: &Ctx,
    members: &HashSet<&str>,
    impls: &crate::TraitImpls<'_>,
    out: &[Vec<Site>],
) -> ExampleRoots {
    let (example_targets, active_roots, mut missing) = example_targets(input, example_docs);
    missing_helpers(input, example_docs, &mut missing);
    if !missing.is_empty() {
        return ExampleRoots {
            example_targets,
            roots: None,
            missing,
        };
    }
    if active_roots.is_empty() {
        return ExampleRoots {
            example_targets,
            roots: Some(Vec::new()),
            missing,
        };
    }

    let defs = example_definitions(input, example_docs, members);
    let index = ExampleIndex::new(&defs, &active_roots);
    let edges = index.edges(input, example_docs, ctx, members, impls);
    let entries = index.traverse(&active_roots, &edges, ctx, out);
    ExampleRoots {
        example_targets,
        roots: Some(entries),
        missing,
    }
}

fn example_definitions(
    input: &Input,
    example_docs: &ExampleDocs,
    members: &HashSet<&str>,
) -> Vec<ExDef> {
    let ix = input.index;
    // Collect function definitions inside all example-only documents (skipping #[test] / #[cfg(test)]).
    let mut ex_defs: Vec<ExDef> = Vec::new();
    for (di, &is_ex) in example_docs.example_only.iter().enumerate() {
        if !is_ex {
            continue;
        }
        let Some((text, syn)) = example_docs.sources.get(&di) else {
            continue;
        };
        let d = &ix.documents[di];
        let lines: Vec<&str> = text.lines().collect();
        let mut cfg_test_mods: Vec<String> = Vec::new();
        for def in &d.defs {
            if ix.kind(&def.symbol) == crate::index::Kind::Module
                && def.symbol.ends_with('/')
                && let Some(it) = source::cut(&lines, def.range)
                && is_cfg_test(&it.attrs)
            {
                cfg_test_mods.push(def.symbol.to_string());
            }
        }
        for def in &d.defs {
            let Some((sym, range, Some(item))) =
                indexed_function(def, ix.kind(&def.symbol), members, syn.as_ref(), &lines)
            else {
                continue;
            };
            if !item.code.trim_end().ends_with('}') {
                continue;
            }
            if is_test_attr(&item.attrs)
                || is_cfg_test(&item.attrs)
                || cfg_test_mods
                    .iter()
                    .any(|m| def.symbol.starts_with(m.as_str()))
            {
                continue;
            }
            ex_defs.push(ExDef {
                symbol: def.symbol.clone(),
                sym,
                doc: di,
                range,
            });
        }
    }

    ex_defs
}

struct ExampleIndex<'a> {
    defs: &'a [ExDef],
    per_doc: HashMap<usize, Vec<usize>>,
    by_symbol: BySymbol<'a>,
    ranges: HashMap<usize, syntax::RangeIndex>,
    roots: HashSet<usize>,
}

impl<'a> ExampleIndex<'a> {
    fn new(ex_defs: &'a [ExDef], active_roots: &[usize]) -> Self {
        let mut per_doc: HashMap<usize, Vec<usize>> = HashMap::new();
        let ex_by_symbol = index_by_symbol(ex_defs.iter().map(|d| &*d.symbol));
        for (ei, d) in ex_defs.iter().enumerate() {
            per_doc.entry(d.doc).or_default().push(ei);
        }
        for v in per_doc.values_mut() {
            v.sort_by_key(|&i| {
                (
                    ex_defs[i].range.start,
                    std::cmp::Reverse(ex_defs[i].range.end),
                )
            });
        }
        let ranges: HashMap<_, _> = per_doc
            .iter()
            .map(|(&doc, fns)| {
                (
                    doc,
                    syntax::RangeIndex::new(fns.iter().map(|&i| ex_defs[i].range)),
                )
            })
            .collect();
        Self {
            defs: ex_defs,
            per_doc,
            by_symbol: ex_by_symbol,
            ranges,
            roots: active_roots.iter().copied().collect(),
        }
    }

    fn edges(
        &self,
        input: &Input,
        example_docs: &ExampleDocs,
        ctx: &Ctx,
        members: &HashSet<&str>,
        impls: &crate::TraitImpls<'_>,
    ) -> Vec<Vec<ExEdge>> {
        let ix = input.index;
        let ws = input.workspace;

        // Build outgoing references for each example function.
        let mut ex_out: Vec<Vec<ExEdge>> = vec![Vec::new(); self.defs.len()];
        let mut pkg_linkable_cache: HashMap<usize, Option<HashSet<&str>>> = HashMap::new();
        for (di, &is_ex) in example_docs.example_only.iter().enumerate() {
            if !is_ex {
                continue;
            }
            let d = &ix.documents[di];
            let pkg_idx = ws
                .package_of(&d.path)
                .and_then(|owner| ws.packages.iter().position(|p| std::ptr::eq(p, owner)));
            let lib_name = pkg_idx.and_then(|pi| {
                ws.packages[pi]
                    .targets
                    .iter()
                    .find(|t| t.kind.iter().any(|k| LIB_KINDS.contains(&k.as_str())))
                    .map(|t| t.name.replace('-', "_"))
            });
            let Some(((text, syn), ranges)) =
                example_docs.sources.get(&di).zip(self.ranges.get(&di))
            else {
                continue;
            };
            let lines: Vec<_> = text.lines().collect();

            let linkable = pkg_idx.and_then(|pi| {
                pkg_linkable_cache
                    .entry(pi)
                    .or_insert_with(|| example_linkable(ws, pi))
                    .as_ref()
            });

            for r in &d.refs {
                let Some(from) = ranges.find(r.at, |_| true).map(|i| self.per_doc[&di][i]) else {
                    continue;
                };
                let through_lib = lib_name.as_deref().is_some_and(|name| {
                    let line = lines.get(r.at.line as usize).copied().unwrap_or("");
                    through_crate(line, r.at, syn.as_ref(), name)
                });

                if let Some(edge) = self.resolve(ctx, example_docs, di, from, r, through_lib) {
                    ex_out[from].push(edge);
                }
                trait_edges(ctx, members, impls, r, linkable, &mut ex_out[from]);
            }
        }
        ex_out
    }

    fn resolve(
        &self,
        ctx: &Ctx,
        docs: &ExampleDocs,
        di: usize,
        from: usize,
        r: &crate::index::Ref,
        through_lib: bool,
    ) -> Option<ExEdge> {
        // 1. Check example-local helpers (avoid jumping into a different example target's root file).
        if !through_lib && let Some(cands) = self.by_symbol.get(&*r.symbol) {
            let visible = cands.iter().copied().filter(|&cand| {
                cand != from
                    && (self.defs[cand].doc == di || !self.roots.contains(&self.defs[cand].doc))
            });
            let pick = closest_function(ctx.ix, di, visible, |i| self.defs[i].doc);
            if let Some(target_ei) = pick {
                return Some(ExEdge::Ex(target_ei));
            }
        }
        // 2. Resolve to graph or test-only definitions in `ctx`, with alias fallback for
        //    helpers shared with normal modules under a different `#[path]` module name.
        let to = ctx
            .resolve(&r.symbol, di, r.at)
            .or_else(|| resolve_shared_alias(&r.symbol, &docs.shared_mod_links, ctx))?;
        match ctx.defs[to].role {
            Role::Graph => Some(ExEdge::Graph(to)),
            Role::TestOnly => Some(ExEdge::TestOnly(to)),
            Role::Test => None,
        }
    }

    fn traverse(
        &self,
        active_roots: &[usize],
        ex_out: &[Vec<ExEdge>],
        ctx: &Ctx,
        out: &[Vec<Site>],
    ) -> Vec<String> {
        // Traverse from each active example target's `src_path` (`main`, or all top defs if no `main`).
        let mut entries: Vec<String> = Vec::new();
        let mut entry_seen: HashSet<usize> = HashSet::new();
        let mut visited_ex: HashSet<usize> = HashSet::new();
        let mut visited_test_only: HashSet<usize> = HashSet::new();
        let mut stack_ex: Vec<usize> = Vec::new();
        let mut stack_test_only: Vec<usize> = Vec::new();

        for &root_di in active_roots {
            let Some(defs_in_root) = self.per_doc.get(&root_di) else {
                continue;
            };
            let mains: Vec<usize> = defs_in_root
                .iter()
                .copied()
                .filter(|&ei| self.defs[ei].sym.method() == Some("main"))
                .collect();
            let seeds = if mains.is_empty() {
                defs_in_root.as_slice()
            } else {
                mains.as_slice()
            };
            for &ei in seeds {
                if visited_ex.insert(ei) {
                    stack_ex.push(ei);
                }
            }
        }

        while let Some(ei) = stack_ex.pop() {
            for &edge in &ex_out[ei] {
                match edge {
                    ExEdge::Ex(next) => {
                        if visited_ex.insert(next) {
                            stack_ex.push(next);
                        }
                    }
                    ExEdge::Graph(g) => {
                        if entry_seen.insert(g) {
                            entries.push(ctx.ids[g].clone());
                        }
                    }
                    ExEdge::TestOnly(t) => {
                        if visited_test_only.insert(t) {
                            stack_test_only.push(t);
                        }
                    }
                }
            }
        }

        collect_test_helpers(
            ctx,
            out,
            stack_test_only,
            &mut visited_test_only,
            &mut entry_seen,
            &mut entries,
        );
        entries
    }
}

fn collect_test_helpers(
    ctx: &Ctx,
    out: &[Vec<Site>],
    mut stack_test_only: Vec<usize>,
    visited_test_only: &mut HashSet<usize>,
    entry_seen: &mut HashSet<usize>,
    entries: &mut Vec<String>,
) {
    while let Some(f) = stack_test_only.pop() {
        for s in &out[f] {
            let to = s.to;
            match ctx.defs[to].role {
                Role::Graph => {
                    if entry_seen.insert(to) {
                        entries.push(ctx.ids[to].clone());
                    }
                }
                Role::TestOnly => {
                    if visited_test_only.insert(to) {
                        stack_test_only.push(to);
                    }
                }
                Role::Test => {}
            }
        }
    }
}

fn trait_edges(
    ctx: &Ctx,
    members: &HashSet<&str>,
    impls: &crate::TraitImpls<'_>,
    r: &crate::index::Ref,
    linkable: Option<&HashSet<&str>>,
    edges: &mut Vec<ExEdge>,
) {
    // 3. Workspace trait method calls inside examples -> linkable graph implementations.
    if let Some(sym) = workspace_trait_method(ctx.ix, &r.symbol, members)
        && let Some(key) = trait_key(&r.symbol, &sym)
        && let Some(list) = impls.get(&key)
    {
        for &to in list {
            let together = linkable.is_none_or(|s| s.contains(ctx.defs[to].sym.package.as_str()));
            if together {
                edges.push(ExEdge::Graph(to));
            }
        }
    }
}
