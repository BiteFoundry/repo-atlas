//! Diagnostics for excluded workspace crates (D4) and test/example reachability of `nowhere`
//! functions (D3).
use crate::index::{Pos, Range, Sym};
use crate::symbol::Symbol;
use crate::{
    Ctx, Def, Input, LIB_KINDS, Role, Site, in_test_dir, is_test_attr, path_at, shared_dirs,
    source, syntax, target_of, trait_name, workspace,
};
use atlas_engine::{NowhereReach, View};
use atlas_model::schema::{Atlas, Crate, Test};
use quote::ToTokens;
use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};

/// Why a workspace member crate has no functions in the public call graph (`atlas.crates`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ExcludedCrateReason {
    /// Used only as a dev-dependency inside the workspace (`Workspace::dev_only_crates`);
    /// its helpers become `Role::TestOnly` so tests calling through them keep their entries.
    DevOnly,
    /// Excluded by `atlas.toml` `exclude` path prefixes.
    ConfigExcluded,
    /// No SCIP document fell inside this package's directory.
    NoIndexDocuments,
    /// Indexed functions in this package were all `#[test]` or `Role::TestOnly`.
    TestOnly,
    /// Indexed documents existed, but none had a function body in graph sources (for example,
    /// only types/consts/trait declarations, or only non-graph targets such as examples/benches).
    NoGraphFunctions,
}

impl ExcludedCrateReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DevOnly => "devOnly",
            Self::ConfigExcluded => "configExcluded",
            Self::NoIndexDocuments => "noIndexDocuments",
            Self::TestOnly => "testOnly",
            Self::NoGraphFunctions => "noGraphFunctions",
        }
    }
}

/// One workspace member crate absent from the public graph (`atlas.crates`), with the observed
/// reason and how many test / test-only records remain associated with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExcludedCrate {
    pub name: String,
    pub reason: ExcludedCrateReason,
    pub detail: String,
    /// `#[test]` functions recorded in `atlas.tests` for this crate
    pub tests: usize,
    /// share of `tests` that reach at least one public graph function (directly or via helpers)
    pub tests_with_entry: usize,
    /// `Role::TestOnly` helper functions collected in this crate
    pub test_only_functions: usize,
}

/// Whether both test and example roots were completely collected for the `nowhere` breakdown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ReachScope {
    #[default]
    Complete,
    Unknown,
}

/// Additional reachability of `unreached.nowhere` functions from tests (`tests[].entry`) and
/// Cargo examples (`kind = "example"`), partitioned without overlap.
///
/// When `scope == ReachScope::Complete`, `test_only + example_only + test_and_example + unreached`
/// equals `unreached.nowhere`. When root information is missing from the input, `scope` is
/// `ReachScope::Unknown`, the four category counts stay `None` (omitted), and `missing_roots`
/// explains what was missing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NowhereBreakdown {
    pub scope: ReachScope,
    /// distinct graph function entry IDs collected from `tests[].entry` (`None` if incomplete)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_roots: Option<usize>,
    /// active Cargo `example` targets inspected (non-optional, or present in the SCIP index)
    pub example_targets: usize,
    /// distinct graph function entry IDs collected from Cargo examples (`None` if incomplete)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub example_roots: Option<usize>,
    /// `nowhere` functions reached by tests only
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_only: Option<usize>,
    /// `nowhere` functions reached by examples only
    #[serde(skip_serializing_if = "Option::is_none")]
    pub example_only: Option<usize>,
    /// `nowhere` functions reached by both tests and examples
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_and_example: Option<usize>,
    /// `nowhere` functions not reached from any analyzed command, external trait, test, or example
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unreached: Option<usize>,
    /// missing, unreadable, or excluded root targets that made `scope == ReachScope::Unknown`
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing_roots: Vec<String>,
}

/// Computes the excluded workspace member crates (`ws.packages` minus `used_crates`) and the
/// observed reason for each exclusion.
pub(crate) fn excluded_crates(
    input: &Input,
    used_crates: &[Crate],
    defs: &[Def],
    tests: &[Test],
    skip_doc: &[bool],
) -> Vec<ExcludedCrate> {
    let ws = input.workspace;
    let ix = input.index;
    let cfg = input.config;
    let used: HashSet<&str> = used_crates.iter().map(|c| c.id.as_str()).collect();
    let dev_only = ws.dev_only_crates();

    let mut docs_by_pkg: HashMap<&str, Vec<usize>> = HashMap::new();
    for (di, d) in ix.documents.iter().enumerate() {
        if let Some(pkg) = ws.package_of(&d.path) {
            docs_by_pkg.entry(pkg.name.as_str()).or_default().push(di);
        }
    }

    let mut test_only_by_pkg: HashMap<&str, usize> = HashMap::new();
    let mut test_defs_by_pkg: HashMap<&str, usize> = HashMap::new();
    for d in defs {
        match d.role {
            Role::TestOnly => *test_only_by_pkg.entry(d.sym.package.as_str()).or_default() += 1,
            Role::Test => *test_defs_by_pkg.entry(d.sym.package.as_str()).or_default() += 1,
            Role::Graph => {}
        }
    }

    let mut tests_by_pkg: HashMap<&str, (usize, usize)> = HashMap::new();
    for t in tests {
        if let Some(k) = t.krate.as_deref() {
            let entry = tests_by_pkg.entry(k).or_default();
            entry.0 += 1;
            if t.entry.as_deref().is_some_and(|e| !e.is_empty()) {
                entry.1 += 1;
            }
        }
    }

    let mut out = Vec::new();
    for p in &ws.packages {
        let name = p.name.as_str();
        if used.contains(name) {
            continue;
        }
        let pkg_docs = docs_by_pkg.get(name).map_or(&[][..], Vec::as_slice);
        let (pkg_tests, pkg_tests_with_entry) = tests_by_pkg.get(name).copied().unwrap_or((0, 0));
        let pkg_test_only = test_only_by_pkg.get(name).copied().unwrap_or(0);
        let pkg_test_defs = test_defs_by_pkg.get(name).copied().unwrap_or(0);

        let all_config_excluded = if !pkg_docs.is_empty() {
            pkg_docs
                .iter()
                .all(|&di| cfg.excluded(&ix.documents[di].path))
        } else {
            (!p.dir.is_empty() && cfg.excluded(&format!("{}/", p.dir)))
                || (!p.targets.is_empty() && p.targets.iter().all(|t| cfg.excluded(&t.src_path)))
        };

        let (reason, detail) = if all_config_excluded {
            (
                ExcludedCrateReason::ConfigExcluded,
                "atlas.toml의 exclude 규칙으로 공개 그래프에서 제외됨".to_string(),
            )
        } else if dev_only.contains(name) {
            let detail = if pkg_tests > 0 {
                format!(
                    "workspace dev-dependency 전용 crate라 시험 지원 코드(Role::TestOnly)로 분류되어 공개 그래프에서 제외됨 (소속 테스트 {pkg_tests}개 중 {pkg_tests_with_entry}개가 제품 함수 진입점을 유지)"
                )
            } else {
                "workspace dev-dependency 전용 crate라 시험 지원 코드(Role::TestOnly)로 분류되어 공개 그래프에서 제외됨"
                    .to_string()
            };
            (ExcludedCrateReason::DevOnly, detail)
        } else if pkg_docs.is_empty() {
            (
                ExcludedCrateReason::NoIndexDocuments,
                "SCIP 색인에 이 crate의 문서가 없음".to_string(),
            )
        } else if pkg_test_defs > 0 || pkg_test_only > 0 {
            (
                ExcludedCrateReason::TestOnly,
                "색인된 함수가 모두 테스트 또는 테스트 전용 코드로 분류됨".to_string(),
            )
        } else if pkg_docs.iter().all(|&di| skip_doc[di]) {
            (
                ExcludedCrateReason::NoGraphFunctions,
                "공개 그래프 대상 소스(examples/benches/build.rs 제외)가 없음".to_string(),
            )
        } else {
            (
                ExcludedCrateReason::NoGraphFunctions,
                "공개 그래프에 포함할 본문 있는 함수가 없음".to_string(),
            )
        };

        out.push(ExcludedCrate {
            name: p.name.clone(),
            reason,
            detail,
            tests: pkg_tests,
            tests_with_entry: pkg_tests_with_entry,
            test_only_functions: pkg_test_only,
        });
    }
    out
}

/// SCIP documents belonging to Cargo `example` targets (standard `examples/` or custom manifest
/// paths and their out-of-line submodules), kept out of the public call graph while their source
/// texts are retained for example reachability tracing.
pub(crate) struct ExampleDocs {
    pub is_example: Vec<bool>,
    pub texts: HashMap<usize, String>,
}

fn is_cfg_test(attrs: &str) -> bool {
    let ctx = crate::cfg::CfgContext {
        test: false,
        features: None,
        target: None,
    };
    crate::cfg::CfgExpr::all(crate::cfg::parse_attrs_str(attrs)).eval(&ctx)
        == crate::cfg::Tri::False
}

fn is_example_target(t: &workspace::Target) -> bool {
    t.kind.iter().any(|k| k == "example")
}

fn is_non_example_target_file(ws: &workspace::Workspace, path: &str) -> bool {
    let Some(pkg) = ws.package_of(path) else {
        return true;
    };
    if pkg
        .targets
        .iter()
        .any(|t| !is_example_target(t) && t.src_path == path)
    {
        return true;
    }
    if target_of(pkg, path).is_some_and(|ti| !is_example_target(&pkg.targets[ti])) {
        return true;
    }
    // Never absorb `src/` files unless they explicitly belong to an example target.
    ws.in_package(path).starts_with("src/")
        && !pkg
            .targets
            .iter()
            .any(|t| is_example_target(t) && t.src_path == path)
        && !target_of(pkg, path).is_some_and(|ti| is_example_target(&pkg.targets[ti]))
}

fn normalize_rel_path(base_dir: &str, rel: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let rel_norm = rel.replace('\\', "/");
    for seg in base_dir
        .split('/')
        .chain(rel_norm.split('/'))
        .filter(|s| !s.is_empty() && *s != ".")
    {
        if seg == ".." {
            parts.pop();
        } else {
            parts.push(seg);
        }
    }
    parts.join("/")
}

/// Out-of-line non-`#[cfg(test)]` `mod name;` declarations in `text`: `(name, #[path])`.
fn out_of_line_mods(text: &str) -> Vec<(String, Option<String>)> {
    fn attr_is(a: &syn::Attribute, name: &str) -> bool {
        a.path().is_ident(name)
    }
    fn is_cfg_test_attr(a: &syn::Attribute) -> bool {
        attr_is(a, "cfg")
            && a.meta
                .to_token_stream()
                .to_string()
                .split_whitespace()
                .collect::<String>()
                == "cfg(test)"
    }
    fn walk_items(items: &[syn::Item], out: &mut Vec<(String, Option<String>)>) {
        for item in items {
            let syn::Item::Mod(m) = item else { continue };
            if m.attrs.iter().any(is_cfg_test_attr) {
                continue;
            }
            if let Some((_, inner)) = &m.content {
                walk_items(inner, out);
            } else {
                let path =
                    m.attrs
                        .iter()
                        .find(|a| attr_is(a, "path"))
                        .and_then(|a| match &a.meta {
                            syn::Meta::NameValue(nv) => match &nv.value {
                                syn::Expr::Lit(syn::ExprLit {
                                    lit: syn::Lit::Str(s),
                                    ..
                                }) => Some(s.value()),
                                _ => None,
                            },
                            _ => None,
                        });
                out.push((m.ident.to_string(), path));
            }
        }
    }
    let mut out = Vec::new();
    if let Ok(file) = syn::parse_file(text) {
        walk_items(&file.items, &mut out);
    }
    proc_macro2::extra::invalidate_current_thread_spans();
    out
}

/// Finds all SCIP documents belonging to Cargo examples (both standard `examples/` paths and
/// custom `[[example]] path = ...` targets, plus their out-of-line `mod` helper files).
pub(crate) fn find_example_docs(input: &Input) -> ExampleDocs {
    let ix = input.index;
    let ws = input.workspace;
    let mut is_example = vec![false; ix.documents.len()];
    let mut texts: HashMap<usize, String> = HashMap::new();
    let doc_by_path: HashMap<&str, usize> = ix
        .documents
        .iter()
        .enumerate()
        .map(|(di, d)| (d.path.as_str(), di))
        .collect();
    let example_root_paths: HashSet<&str> = ws
        .packages
        .iter()
        .flat_map(|p| p.targets.iter())
        .filter(|t| is_example_target(t))
        .map(|t| t.src_path.as_str())
        .collect();

    let mut queue: VecDeque<usize> = VecDeque::new();
    for (di, d) in ix.documents.iter().enumerate() {
        let Some(pkg) = ws.package_of(&d.path) else {
            continue;
        };
        if input.config.excluded(&d.path) {
            continue;
        }
        let standard = ws.in_package(&d.path).starts_with("examples/");
        let explicit_target = example_root_paths.contains(d.path.as_str())
            || target_of(pkg, &d.path).is_some_and(|ti| is_example_target(&pkg.targets[ti]));
        if standard || explicit_target {
            is_example[di] = true;
            queue.push_back(di);
        }
    }

    while let Some(di) = queue.pop_front() {
        let path = ix.documents[di].path.as_str();
        let Some(text) = (input.read)(path) else {
            continue;
        };
        let mods = out_of_line_mods(&text);
        texts.insert(di, text);
        if mods.is_empty() {
            continue;
        }
        let (dir, base) = path.rsplit_once('/').unwrap_or(("", path));
        let stem = base.strip_suffix(".rs").unwrap_or(base);
        let is_root = example_root_paths.contains(path) || matches!(stem, "mod" | "main" | "lib");
        for (mod_name, explicit) in mods {
            let candidates: Vec<String> = if let Some(rel) = explicit {
                vec![normalize_rel_path(dir, &rel)]
            } else if is_root {
                vec![
                    normalize_rel_path(dir, &format!("{mod_name}.rs")),
                    normalize_rel_path(dir, &format!("{mod_name}/mod.rs")),
                    normalize_rel_path(dir, &format!("{stem}/{mod_name}.rs")),
                    normalize_rel_path(dir, &format!("{stem}/{mod_name}/mod.rs")),
                ]
            } else {
                vec![
                    normalize_rel_path(dir, &format!("{stem}/{mod_name}.rs")),
                    normalize_rel_path(dir, &format!("{stem}/{mod_name}/mod.rs")),
                ]
            };
            for cand in candidates {
                if let Some(&cand_di) = doc_by_path.get(cand.as_str())
                    && !is_example[cand_di]
                    && !input.config.excluded(&cand)
                    && !is_non_example_target_file(ws, &cand)
                {
                    is_example[cand_di] = true;
                    queue.push_back(cand_di);
                }
            }
        }
    }

    ExampleDocs { is_example, texts }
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

/// Collects the graph function entry IDs reached from Cargo `example` targets (via example helper
/// functions and `Role::TestOnly` helpers), and records any missing active example targets.
pub(crate) fn collect_example_roots(
    input: &Input,
    example_docs: &ExampleDocs,
    ctx: &Ctx,
    members: &HashSet<&str>,
    impls: &HashMap<(&str, &str), Vec<usize>>,
    out: &[Vec<Site>],
) -> ExampleRoots {
    let ix = input.index;
    let ws = input.workspace;
    let doc_by_path: HashMap<&str, usize> = ix
        .documents
        .iter()
        .enumerate()
        .map(|(di, d)| (d.path.as_str(), di))
        .collect();

    let mut example_targets = 0usize;
    let mut missing: Vec<String> = Vec::new();
    let mut active_roots: Vec<(usize, usize)> = Vec::new();
    let mut root_doc_set: HashSet<usize> = HashSet::new();

    for (pkg_idx, pkg) in ws.packages.iter().enumerate() {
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
                    if !example_docs.texts.contains_key(&di) {
                        missing.push(format!("example:{} (소스를 읽지 못함)", t.src_path));
                    } else {
                        active_roots.push((pkg_idx, di));
                        root_doc_set.insert(di);
                    }
                }
            }
        }
    }

    // Any discovered example helper file present in SCIP whose source could not be read also makes
    // example root collection incomplete.
    for (di, &is_ex) in example_docs.is_example.iter().enumerate() {
        if is_ex && !example_docs.texts.contains_key(&di) {
            let msg = format!("example:{} (소스를 읽지 못함)", ix.documents[di].path);
            if !missing.contains(&msg) {
                missing.push(msg);
            }
        }
    }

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

    // Collect function definitions inside all example documents (skipping #[test] / #[cfg(test)]).
    let mut ex_defs: Vec<ExDef> = Vec::new();
    let mut ex_uses: HashMap<usize, Vec<(String, Vec<String>)>> = HashMap::new();
    for (di, &is_ex) in example_docs.is_example.iter().enumerate() {
        if !is_ex {
            continue;
        }
        let Some(text) = example_docs.texts.get(&di) else {
            continue;
        };
        let d = &ix.documents[di];
        let lines: Vec<&str> = text.lines().collect();
        let syn = syntax::parse(text);
        proc_macro2::extra::invalidate_current_thread_spans();
        if let Some(s) = &syn {
            ex_uses.insert(di, s.uses.clone());
        }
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
            let kind = ix.kind(&def.symbol);
            let written_as_fn = syn.as_ref().is_some_and(|s| s.is_fn_at(def.at));
            if !kind.is_function() && !written_as_fn {
                continue;
            }
            let Some(sym) = Symbol::parse(&def.symbol) else {
                continue;
            };
            if !members.contains(sym.package.as_str()) {
                continue;
            }
            let range = syn
                .as_ref()
                .and_then(|s| s.narrow(def.at, def.range))
                .unwrap_or(def.range);
            let Some(item) = source::cut(&lines, range) else {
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

    let mut per_doc: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut ex_by_symbol: HashMap<&str, Vec<usize>> = HashMap::new();
    for (ei, d) in ex_defs.iter().enumerate() {
        per_doc.entry(d.doc).or_default().push(ei);
        ex_by_symbol.entry(&*d.symbol).or_default().push(ei);
    }
    for v in per_doc.values_mut() {
        v.sort_by_key(|&i| {
            (
                ex_defs[i].range.start,
                std::cmp::Reverse(ex_defs[i].range.end),
            )
        });
    }
    let enclosing_ex = |doc: usize, at: Pos| -> Option<usize> {
        let v = per_doc.get(&doc)?;
        let n = v.partition_point(|&i| ex_defs[i].range.start <= at);
        v[..n]
            .iter()
            .rev()
            .copied()
            .find(|&i| ex_defs[i].range.contains(at))
    };

    // Build outgoing references for each example function.
    let mut ex_out: Vec<Vec<ExEdge>> = vec![Vec::new(); ex_defs.len()];
    let mut pkg_linkable_cache: HashMap<usize, Option<HashSet<&str>>> = HashMap::new();
    for (di, &is_ex) in example_docs.is_example.iter().enumerate() {
        if !is_ex {
            continue;
        }
        let d = &ix.documents[di];
        let pkg_idx = ws
            .packages
            .iter()
            .position(|p| ws.package_of(&d.path).is_some_and(|q| std::ptr::eq(p, q)));
        let lib_name = pkg_idx.and_then(|pi| {
            ws.packages[pi]
                .targets
                .iter()
                .find(|t| t.kind.iter().any(|k| LIB_KINDS.contains(&k.as_str())))
                .map(|t| t.name.replace('-', "_"))
        });
        let text = example_docs
            .texts
            .get(&di)
            .map(String::as_str)
            .unwrap_or("");
        let uses = ex_uses.get(&di).map_or(&[][..], Vec::as_slice);
        let linkable = pkg_idx.and_then(|pi| {
            pkg_linkable_cache
                .entry(pi)
                .or_insert_with(|| example_linkable(ws, pi))
                .as_ref()
        });

        for r in &d.refs {
            let Some(from) = enclosing_ex(di, r.at) else {
                continue;
            };
            let through_lib = lib_name.as_deref().is_some_and(|ln| {
                let line = text.lines().nth(r.at.line as usize).unwrap_or("");
                path_at(line, r.at.col as usize).is_some_and(|(head, _)| {
                    let head = uses
                        .iter()
                        .find(|(n, _)| n == head)
                        .and_then(|(_, path)| path.first())
                        .map_or(head, String::as_str);
                    head == ln
                })
            });

            // 1. Check example-local helpers (avoid jumping into a different example target's root file).
            let mut shadowed_by_ex = false;
            if !through_lib && let Some(cands) = ex_by_symbol.get(&*r.symbol) {
                let pick = cands
                    .iter()
                    .copied()
                    .filter(|&cand| {
                        cand != from
                            && (ex_defs[cand].doc == di
                                || !root_doc_set.contains(&ex_defs[cand].doc))
                    })
                    .max_by_key(|&cand| {
                        (
                            ex_defs[cand].doc == di,
                            shared_dirs(&ix.documents[ex_defs[cand].doc].path, &d.path),
                            std::cmp::Reverse(cand),
                        )
                    });
                if let Some(target_ei) = pick {
                    ex_out[from].push(ExEdge::Ex(target_ei));
                    shadowed_by_ex = true;
                }
            }

            // 2. Resolve to graph or test-only definitions in `ctx`.
            if !shadowed_by_ex && let Some(to) = ctx.resolve(&r.symbol, di, r.at) {
                match ctx.defs[to].role {
                    Role::Graph => ex_out[from].push(ExEdge::Graph(to)),
                    Role::TestOnly => ex_out[from].push(ExEdge::TestOnly(to)),
                    Role::Test => {}
                }
            }

            // 3. Workspace trait method calls inside examples -> linkable graph implementations.
            if ix.is_trait_method(&r.symbol)
                && let Some(sym) = Symbol::parse(&r.symbol)
                && members.contains(sym.package.as_str())
                && let (Some(tr), Some(m)) = (sym.owner_type(), sym.method())
                && let Some(list) = impls.get(&(trait_name(tr), m))
            {
                for &to in list {
                    let together =
                        linkable.is_none_or(|s| s.contains(ctx.defs[to].sym.package.as_str()));
                    if together {
                        ex_out[from].push(ExEdge::Graph(to));
                    }
                }
            }
        }
    }

    // Traverse from each active example target's `src_path` (`main`, or all top defs if no `main`).
    let mut entries: Vec<String> = Vec::new();
    let mut entry_seen: HashSet<usize> = HashSet::new();
    let mut visited_ex: HashSet<usize> = HashSet::new();
    let mut visited_test_only: HashSet<usize> = HashSet::new();
    let mut stack_ex: Vec<usize> = Vec::new();
    let mut stack_test_only: Vec<usize> = Vec::new();

    for &(_, root_di) in &active_roots {
        let Some(defs_in_root) = per_doc.get(&root_di) else {
            continue;
        };
        let mains: Vec<usize> = defs_in_root
            .iter()
            .copied()
            .filter(|&ei| ex_defs[ei].sym.method() == Some("main"))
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

    ExampleRoots {
        example_targets,
        roots: Some(entries),
        missing,
    }
}

/// Collects distinct graph function entry IDs from `atlas.tests` and checks whether any active
/// integration test target or out-of-line test module was missing, unreadable, or excluded.
fn collect_test_roots(
    input: &Input,
    atlas: &Atlas,
    skip_doc: &[bool],
    texts: &[Option<String>],
    test_dirs: &[String],
) -> (Option<Vec<String>>, Vec<String>) {
    let ix = input.index;
    let ws = input.workspace;
    let doc_by_path: HashMap<&str, usize> = ix
        .documents
        .iter()
        .enumerate()
        .map(|(di, d)| (d.path.as_str(), di))
        .collect();

    let mut missing = Vec::new();
    for pkg in &ws.packages {
        for t in pkg
            .targets
            .iter()
            .filter(|t| t.kind.iter().any(|k| k == "test"))
        {
            let doc_opt = doc_by_path.get(t.src_path.as_str()).copied();
            if input.config.excluded(&t.src_path) {
                if !t.optional_feature || doc_opt.is_some() {
                    missing.push(format!("test:{} (atlas.toml exclude로 제외됨)", t.src_path));
                }
                continue;
            }
            match doc_opt {
                None => {
                    if !t.optional_feature {
                        missing.push(format!("test:{} (SCIP 색인에 없음)", t.src_path));
                    }
                }
                Some(di) if skip_doc[di] || texts[di].is_none() => {
                    missing.push(format!("test:{} (소스를 읽지 못함)", t.src_path));
                }
                Some(_) => {}
            }
        }
    }

    for (di, d) in ix.documents.iter().enumerate() {
        if in_test_dir(test_dirs, &d.path) && (skip_doc[di] || texts[di].is_none()) {
            let why = if input.config.excluded(&d.path) {
                "atlas.toml exclude로 제외됨"
            } else {
                "소스를 읽지 못함"
            };
            let msg = format!("test:{} ({why})", d.path);
            if !missing.contains(&msg) {
                missing.push(msg);
            }
        }
    }

    let mut seen: HashSet<&str> = HashSet::new();
    let mut roots: Vec<String> = Vec::new();
    for t in atlas.tests.iter().flatten() {
        let Some(entries) = t.entry.as_deref() else {
            missing.push(format!("test:{} (entry 미기재)", t.name));
            continue;
        };
        for id in entries {
            if seen.insert(id.as_str()) {
                roots.push(id.clone());
            }
        }
    }

    if !missing.is_empty() {
        return (None, missing);
    }
    (Some(roots), missing)
}

/// Computes `NowhereBreakdown` using `atlas_engine::View::nowhere_reach` (backed by
/// `Graph::reached_from`).
pub(crate) fn nowhere_breakdown(
    input: &Input,
    atlas: &Atlas,
    view: &View<'_>,
    skip_doc: &[bool],
    texts: &[Option<String>],
    test_dirs: &[String],
    example_roots: &ExampleRoots,
) -> NowhereBreakdown {
    let (test_roots, mut missing_roots) =
        collect_test_roots(input, atlas, skip_doc, texts, test_dirs);
    for m in &example_roots.missing {
        if !missing_roots.contains(m) {
            missing_roots.push(m.clone());
        }
    }

    let test_root_refs: Option<Vec<&str>> = test_roots
        .as_deref()
        .map(|v| v.iter().map(String::as_str).collect());
    let example_root_refs: Option<Vec<&str>> = example_roots
        .roots
        .as_deref()
        .map(|v| v.iter().map(String::as_str).collect());

    match view.nowhere_reach(test_root_refs.as_deref(), example_root_refs.as_deref()) {
        NowhereReach::Complete {
            test_only,
            example_only,
            test_and_example,
            unreached,
        } => NowhereBreakdown {
            scope: ReachScope::Complete,
            test_roots: test_roots.as_ref().map(Vec::len),
            example_targets: example_roots.example_targets,
            example_roots: example_roots.roots.as_ref().map(Vec::len),
            test_only: Some(test_only.len()),
            example_only: Some(example_only.len()),
            test_and_example: Some(test_and_example.len()),
            unreached: Some(unreached.len()),
            missing_roots: Vec::new(),
        },
        NowhereReach::Unknown => NowhereBreakdown {
            scope: ReachScope::Unknown,
            test_roots: test_roots.as_ref().map(Vec::len),
            example_targets: example_roots.example_targets,
            example_roots: example_roots.roots.as_ref().map(Vec::len),
            test_only: None,
            example_only: None,
            test_and_example: None,
            unreached: None,
            missing_roots,
        },
    }
}
