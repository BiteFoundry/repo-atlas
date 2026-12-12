use crate::index::{Index, Kind};
use crate::report::BuildReport;
use crate::workspace::Workspace;
use crate::{Input, cfg, reach, source, syntax};
use atlas_common::par;
use std::collections::{BTreeMap, HashMap};

/// Where the code of `mod name;` declared in `file` lives, without `.rs`: `a/b.rs` → `a/b/name`,
/// `a/mod.rs` (also `lib.rs`, `main.rs`) → `a/name`. A `#[path]` is relative to the file's folder.
/// Both `<dir>.rs` and `<dir>/mod.rs`, and files under `<dir>/`, are the module's code.
pub(super) fn test_module_dir(file: &str, name: &str, path: Option<&str>) -> String {
    let (dir, base) = file.rsplit_once('/').unwrap_or(("", file));
    let join = |a: &str, b: &str| {
        if a.is_empty() {
            b.to_string()
        } else {
            format!("{a}/{b}")
        }
    };
    if let Some(p) = path {
        return join(dir, p.strip_suffix(".rs").unwrap_or(p));
    }
    let stem = base.strip_suffix(".rs").unwrap_or(base);
    if ["mod", "lib", "main"].contains(&stem) {
        join(dir, name)
    } else {
        join(&join(dir, stem), name)
    }
}

/// What the SCIP documents' source files gave: their text (none for files the graph leaves out)
/// and which documents those are.
pub(super) fn skip_graph_documents(
    input: &Input,
    examples: &reach::ExampleDocs,
    report: &mut BuildReport,
) -> Vec<bool> {
    let mut matched = 0;
    let skip: Vec<_> = input
        .index
        .documents
        .iter()
        .enumerate()
        .map(|(di, d)| {
            let in_ws = input.workspace.package_of(&d.path).is_some();
            matched += usize::from(in_ws);
            let inner = input.workspace.in_package(&d.path);
            !in_ws
                || examples.example_only[di]
                || ["benches/", "examples/"]
                    .iter()
                    .any(|p| inner.starts_with(p))
                || inner == "build.rs"
                || input.config.excluded(&d.path)
        })
        .collect();
    report.index_documents = skip.len();
    report.matched_documents = matched;
    report.files = skip.iter().filter(|&&s| !s).count();
    skip
}

/// Module symbols carrying `#[cfg(...)]` attributes, which everything under them inherits.
pub(super) fn cfg_module_symbols<'a>(
    ix: &'a Index,
    texts: &[Option<String>],
) -> HashMap<&'a str, Vec<cfg::CfgExpr>> {
    let mut out = HashMap::<&str, Vec<_>>::new();
    for (di, d) in ix.documents.iter().enumerate() {
        let Some(text) = &texts[di] else { continue };
        let lines: Vec<&str> = text.lines().collect();
        for def in &d.defs {
            if ix.kind(&def.symbol) == Kind::Module
                && def.symbol.ends_with('/')
                && let Some(it) = source::cut(&lines, def.range)
            {
                let cfgs = cfg::parse_attrs_str(&it.attrs);
                if !cfgs.is_empty() {
                    out.entry(&def.symbol).or_default().extend(cfgs);
                }
            }
        }
    }
    out
}

pub(super) fn normalize_rel_path(base: &str, rel: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for s in [base, rel] {
        for seg in s.split(['/', '\\']) {
            match seg {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                other => parts.push(other),
            }
        }
    }
    parts.join("/")
}

/// Resolves an out-of-line `mod` declaration to its candidate target file paths and optional
/// submodule directory prefix (without `.rs`).
fn resolve_out_of_line_mod(
    parent_file: &str,
    m: &syntax::OutOfLineMod,
    root_or_pathed: bool,
) -> (Vec<String>, Option<String>) {
    let (dir, base) = parent_file.rsplit_once('/').unwrap_or(("", parent_file));
    let stem = base.strip_suffix(".rs").unwrap_or(base);
    let mut cur_dir = if ["mod", "lib", "main"].contains(&stem)
        || root_or_pathed
        || (m.inline_parents.is_empty() && m.path.is_some())
    {
        dir.to_string()
    } else {
        normalize_rel_path(dir, stem)
    };
    for (inline_name, inline_path) in &m.inline_parents {
        match inline_path {
            Some(p) => cur_dir = normalize_rel_path(&cur_dir, p),
            None => cur_dir = normalize_rel_path(&cur_dir, inline_name),
        }
    }
    if let Some(p) = &m.path {
        let resolved = normalize_rel_path(&cur_dir, p);
        if let Some(prefix) = resolved.strip_suffix(".rs") {
            return (vec![resolved.clone()], Some(prefix.to_string()));
        }
        return (
            vec![format!("{resolved}.rs"), format!("{resolved}/mod.rs")],
            Some(resolved),
        );
    }
    let target = normalize_rel_path(&cur_dir, &m.name);
    (
        vec![format!("{target}.rs"), format!("{target}/mod.rs")],
        Some(target),
    )
}

pub(super) type BuildUnit = (usize, usize);
type ModuleLinks = Vec<Vec<(usize, cfg::CfgExpr)>>;

pub(super) struct DocModules {
    pub(super) cfgs: Vec<cfg::CfgExpr>,
    pub(super) units: Vec<BTreeMap<BuildUnit, cfg::CfgExpr>>,
}

fn module_links(
    ix: &Index,
    syntax: &[Option<syntax::Syntax>],
    by_path: &HashMap<&str, usize>,
) -> (ModuleLinks, Vec<bool>) {
    let n = ix.documents.len();
    let mut links: ModuleLinks = vec![Vec::new(); n * 2];
    let mut incoming = vec![false; n];
    let mut prefixes = Vec::new();
    for (di, syn) in syntax.iter().enumerate() {
        let Some(syn) = syn else { continue };
        for pathed in [false, true] {
            let node = di * 2 + usize::from(pathed);
            for m in &syn.out_of_line_mods {
                let gate = cfg::CfgExpr::all(m.cfgs.iter().cloned());
                let (paths, prefix) = resolve_out_of_line_mod(&ix.documents[di].path, m, pathed);
                for path in paths {
                    if let Some(&child) = by_path.get(path.as_str())
                        && child != di
                    {
                        links[node].push((child * 2 + usize::from(m.path.is_some()), gate.clone()));
                        incoming[child] = true;
                    }
                }
                if let Some(prefix) = prefix
                    && !gate.is_unconditional()
                {
                    prefixes.push((node, prefix, gate));
                }
            }
        }
    }
    // A partially indexed module tree can omit intermediate module documents.
    for (di, doc) in ix
        .documents
        .iter()
        .enumerate()
        .filter(|(di, _)| !incoming[*di])
    {
        for (parent, prefix, gate) in &prefixes {
            if parent / 2 != di
                && doc
                    .path
                    .strip_prefix(prefix)
                    .is_some_and(|t| t == ".rs" || t.starts_with('/'))
            {
                links[*parent].push((di * 2, gate.clone()));
            }
        }
    }
    (links, incoming)
}

/// A file can be mounted both as an ordinary module and via a path attribute. Each
/// document has two nodes because the two mounts resolve child modules differently.
pub(super) fn doc_cfgs(
    ix: &Index,
    ws: &Workspace,
    syntax: &[Option<syntax::Syntax>],
) -> DocModules {
    let n = ix.documents.len();
    let by_path: HashMap<&str, usize> = ix
        .documents
        .iter()
        .enumerate()
        .map(|(di, d)| (d.path.as_str(), di))
        .collect();
    let (links, incoming) = module_links(ix, syntax, &by_path);
    let file_cfg: Vec<_> = syntax
        .iter()
        .map(|s| cfg::CfgExpr::all(s.iter().flat_map(|s| s.file_cfgs.iter().cloned())))
        .collect();
    fn walk(
        node: usize,
        gate: cfg::CfgExpr,
        links: &ModuleLinks,
        file_cfg: &[cfg::CfgExpr],
        seen: &mut [bool],
        merge: &mut dyn FnMut(usize, cfg::CfgExpr),
    ) {
        if seen[node] {
            return;
        }
        seen[node] = true;
        let gate = cfg::CfgExpr::all([gate, file_cfg[node / 2].clone()]);
        merge(node / 2, gate.clone());
        for (child, edge) in &links[node] {
            walk(
                *child,
                cfg::CfgExpr::all([gate.clone(), edge.clone()]),
                links,
                file_cfg,
                seen,
                merge,
            );
        }
        seen[node] = false;
    }
    let mut units: Vec<BTreeMap<BuildUnit, cfg::CfgExpr>> = vec![BTreeMap::new(); n];
    let mut seen = vec![false; n * 2];
    let mut visit = |node, merge: &mut dyn FnMut(usize, cfg::CfgExpr)| {
        walk(
            node,
            cfg::CfgExpr::True,
            &links,
            &file_cfg,
            &mut seen,
            merge,
        );
    };
    for (pi, pkg) in ws.packages.iter().enumerate() {
        for (ti, target) in pkg.targets.iter().enumerate() {
            let Some(&di) = by_path.get(target.src_path.as_str()) else {
                continue;
            };
            visit(di * 2 + 1, &mut |doc, gate| {
                units[doc]
                    .entry((pi, ti))
                    .and_modify(|old| {
                        if *old != gate {
                            *old = cfg::CfgExpr::any([old.clone(), gate.clone()]);
                        }
                    })
                    .or_insert(gate);
            });
        }
    }
    let mut fallback = vec![None; n];
    for (di, &linked) in incoming.iter().enumerate() {
        if !linked && units[di].is_empty() && !links[di * 2].is_empty() {
            visit(di * 2, &mut |doc, gate| {
                fallback[doc] = Some(cfg::CfgExpr::any(
                    fallback[doc].take().into_iter().chain([gate]),
                ));
            });
        }
    }
    let cfgs = units
        .iter()
        .enumerate()
        .map(|(di, owners)| {
            if owners.is_empty() {
                fallback[di].take().unwrap_or_else(|| file_cfg[di].clone())
            } else {
                cfg::CfgExpr::any(owners.values().cloned())
            }
        })
        .collect();
    DocModules { cfgs, units }
}

/// Parses each readable source on several threads, releasing span storage after each file.
pub(super) fn parse_sources(texts: &[Option<String>]) -> Vec<Option<syntax::Syntax>> {
    par::map(
        texts.len(),
        |di| texts[di].as_ref().map_or(0, String::len),
        |di| {
            let s = texts[di].as_deref().and_then(syntax::parse);
            proc_macro2::extra::invalidate_current_thread_spans();
            s
        },
    )
}

// files of out-of-line test modules (`#[cfg(test)] mod tests;`) and the modules under them
pub(super) fn test_module_dirs(ix: &Index, syntax: &[Option<syntax::Syntax>]) -> Vec<String> {
    let test_dirs: Vec<String> = ix
        .documents
        .iter()
        .zip(syntax)
        .flat_map(|(d, s)| {
            s.iter()
                .flat_map(|s| s.test_mods.iter())
                .map(|(name, path)| test_module_dir(&d.path, name, path.as_deref()))
        })
        .collect();
    test_dirs
}

/// Whether `path` is a file of an out-of-line test module, or under one.
pub(super) fn in_test_dir(test_dirs: &[String], path: &str) -> bool {
    test_dirs.iter().any(|t| {
        path.strip_prefix(t.as_str())
            .is_some_and(|rest| rest == ".rs" || rest.starts_with('/'))
    })
}
