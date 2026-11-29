//! Diagnostics for excluded workspace crates (D4) and test/example reachability of `nowhere`
//! functions (D3).
use crate::index::{Pos, Range, Sym};
use crate::symbol::{Desc, Symbol};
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
/// equals `unreached.nowhere`, and the four `*_functions` arrays list the sorted function IDs in
/// each category. When root information is missing from the input, `scope` is
/// `ReachScope::Unknown`, the four category counts and ID arrays stay `None` (omitted), and
/// `missing_roots` explains what was missing.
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
    /// sorted function IDs in `test_only` (`None` when `scope == Unknown`)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_only_functions: Option<Vec<String>>,
    /// sorted function IDs in `example_only` (`None` when `scope == Unknown`)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub example_only_functions: Option<Vec<String>>,
    /// sorted function IDs in `test_and_example` (`None` when `scope == Unknown`)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_and_example_functions: Option<Vec<String>>,
    /// sorted function IDs in `unreached` (`None` when `scope == Unknown`)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unreached_functions: Option<Vec<String>>,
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
/// paths and their out-of-line submodules). Example-only files are kept out of the public call
/// graph while their source texts are retained for example reachability tracing; helpers shared
/// with normal targets (`lib`/`bin`/`test`) remain in the normal graph/test pipeline.
pub(crate) struct ExampleDocs {
    /// Documents excluded from the public graph (`skip_doc = true`): example-only documents.
    pub skip_from_graph: Vec<bool>,
    /// Example-only documents whose functions are collected as `ExDef`s.
    pub example_only: Vec<bool>,
    /// Source texts of `example_only` documents.
    pub texts: HashMap<usize, String>,
    /// Out-of-line `mod` declarations inside example targets that resolve to a normal/shared
    /// document: `(package_name, full_module_path_segments, shared_doc_idx)`.
    pub shared_mod_links: Vec<(String, Vec<String>, usize)>,
    /// Missing, excluded, or unreadable submodules discovered along example target module trees.
    pub missing_submodules: Vec<String>,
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

fn is_bench_target(t: &workspace::Target) -> bool {
    t.kind.iter().any(|k| k == "bench")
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

struct ModDecl {
    /// Candidate file paths `(path, own_dir_is_file_dir)` matching Rust's module layout rules.
    candidates: Vec<(String, bool)>,
    /// Module path segments from the declaring file's module scope (e.g. `["inner", "child"]`).
    mod_path: Vec<String>,
    /// Whether this `mod` or any enclosing inline `mod` carries `#[cfg(...)]`.
    has_cfg: bool,
    /// Human-readable module path (`inner::child`) for diagnostics.
    name: String,
}

/// Resolves out-of-line `mod name;` declarations in `text` following Rust's module file layout:
///
/// - Crate roots (`src_path`), `mod.rs`, and files loaded via `#[path = "..."]` resolve plain
///   submodules relative to their containing directory (`own_dir_is_file_dir = true`).
/// - Other non-root `<dir>/<stem>.rs` files resolve plain submodules under `<dir>/<stem>/`, while
///   top-level `#[path = "..."]` resolves relative to `<dir>/`.
/// - Inline `mod inner { ... }` pushes `inner/` (or its own `#[path = "..."]`) for both plain
///   submodules and nested `#[path = "..."]` attributes inside it.
fn out_of_line_mods(
    file_path: &str,
    text: &str,
    own_dir_is_file_dir: bool,
    skip_cfg_test: bool,
) -> Vec<ModDecl> {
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
    fn path_attr(attrs: &[syn::Attribute]) -> Option<String> {
        attrs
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
            })
    }
    fn walk_items(
        items: &[syn::Item],
        plain_dir: &str,
        path_dir: &str,
        prefix_mods: &[String],
        in_cfg: bool,
        skip_cfg_test: bool,
        out: &mut Vec<ModDecl>,
    ) {
        for item in items {
            let syn::Item::Mod(m) = item else { continue };
            if skip_cfg_test && m.attrs.iter().any(is_cfg_test_attr) {
                continue;
            }
            let has_cfg = in_cfg || m.attrs.iter().any(|a| attr_is(a, "cfg"));
            let explicit = path_attr(&m.attrs);
            let ident = m.ident.to_string();
            let mut mod_path = prefix_mods.to_vec();
            mod_path.push(ident.clone());
            if let Some((_, inner)) = &m.content {
                let next_dir = match explicit {
                    Some(rel) => normalize_rel_path(path_dir, &rel),
                    None => normalize_rel_path(plain_dir, &ident),
                };
                walk_items(
                    inner,
                    &next_dir,
                    &next_dir,
                    &mod_path,
                    has_cfg,
                    skip_cfg_test,
                    out,
                );
            } else {
                let candidates = match explicit {
                    Some(rel) => vec![(normalize_rel_path(path_dir, &rel), true)],
                    None => vec![
                        (normalize_rel_path(plain_dir, &format!("{ident}.rs")), false),
                        (
                            normalize_rel_path(plain_dir, &format!("{ident}/mod.rs")),
                            true,
                        ),
                    ],
                };
                let name = mod_path.join("::");
                out.push(ModDecl {
                    candidates,
                    mod_path,
                    has_cfg,
                    name,
                });
            }
        }
    }

    let (file_dir, base) = file_path.rsplit_once('/').unwrap_or(("", file_path));
    let stem = base.strip_suffix(".rs").unwrap_or(base);
    let top_plain_dir = if own_dir_is_file_dir || stem == "mod" {
        file_dir.to_string()
    } else {
        normalize_rel_path(file_dir, stem)
    };
    let mut out = Vec::new();
    if let Ok(file) = syn::parse_file(text) {
        walk_items(
            &file.items,
            &top_plain_dir,
            file_dir,
            &[],
            false,
            skip_cfg_test,
            &mut out,
        );
    }
    proc_macro2::extra::invalidate_current_thread_spans();
    out
}

/// Discovers SCIP documents owned by non-example targets (`lib`, `bin`, `test`, `proc-macro`,
/// `cdylib`, `staticlib`, …) by walking their Rust module trees plus standard `tests/` and
/// uncontested `src/` files, so helpers shared with normal modules are never removed from the
/// public graph or test helpers.
fn discover_normal_docs(input: &Input, doc_by_path: &HashMap<&str, usize>) -> HashSet<usize> {
    let ix = input.index;
    let ws = input.workspace;
    let mut normal: HashSet<usize> = HashSet::new();
    let mut visited: HashSet<(usize, bool)> = HashSet::new();
    let mut queue: VecDeque<(usize, bool)> = VecDeque::new();

    let example_root_dirs: HashSet<&str> = ws
        .packages
        .iter()
        .flat_map(|p| p.targets.iter())
        .filter(|t| is_example_target(t))
        .map(|t| t.src_path.rsplit_once('/').map_or("", |(d, _)| d))
        .collect();

    for p in &ws.packages {
        for t in &p.targets {
            if is_example_target(t) || is_bench_target(t) {
                continue;
            }
            if let Some(&di) = doc_by_path.get(t.src_path.as_str())
                && !input.config.excluded(&t.src_path)
            {
                normal.insert(di);
                if visited.insert((di, true)) {
                    queue.push_back((di, true));
                }
            }
        }
    }

    for (di, d) in ix.documents.iter().enumerate() {
        let Some(pkg) = ws.package_of(&d.path) else {
            continue;
        };
        if input.config.excluded(&d.path) {
            continue;
        }
        let inner = ws.in_package(&d.path);
        let dir = d.path.rsplit_once('/').map_or("", |(dir, _)| dir);
        let in_tests = inner.starts_with("tests/");
        let in_uncontested_non_example_target = target_of(pkg, &d.path).is_some_and(|ti| {
            let t = &pkg.targets[ti];
            !is_example_target(t) && !is_bench_target(t)
        }) && !example_root_dirs.contains(dir);
        if in_tests || in_uncontested_non_example_target {
            normal.insert(di);
            let own_dir = d.path.ends_with("/mod.rs")
                || d.path.ends_with("/lib.rs")
                || d.path.ends_with("/main.rs")
                || pkg
                    .targets
                    .iter()
                    .any(|t| !is_example_target(t) && t.src_path == d.path);
            if visited.insert((di, own_dir)) {
                queue.push_back((di, own_dir));
            }
        }
    }

    while let Some((di, own_dir)) = queue.pop_front() {
        let path = ix.documents[di].path.as_str();
        let Some(text) = (input.read)(path) else {
            continue;
        };
        for decl in out_of_line_mods(path, &text, own_dir, false) {
            for (cand, child_own_dir) in decl.candidates {
                if let Some(&cand_di) = doc_by_path.get(cand.as_str())
                    && !input.config.excluded(&cand)
                {
                    normal.insert(cand_di);
                    if visited.insert((cand_di, child_own_dir)) {
                        queue.push_back((cand_di, child_own_dir));
                    }
                    break;
                }
            }
        }
    }

    normal
}

/// Finds all SCIP documents belonging to Cargo examples (both standard `examples/` paths and
/// custom `[[example]] path = ...` targets, plus their nested inline/out-of-line `mod` helper
/// files), keeping helpers shared with normal targets in the public graph/test pipeline.
pub(crate) fn find_example_docs(input: &Input) -> ExampleDocs {
    let ix = input.index;
    let ws = input.workspace;
    let mut example_only = vec![false; ix.documents.len()];
    let mut texts: HashMap<usize, String> = HashMap::new();
    let mut shared_mod_links: Vec<(String, Vec<String>, usize)> = Vec::new();
    let mut missing_submodules: Vec<String> = Vec::new();
    let doc_by_path: HashMap<&str, usize> = ix
        .documents
        .iter()
        .enumerate()
        .map(|(di, d)| (d.path.as_str(), di))
        .collect();
    let normal_docs = discover_normal_docs(input, &doc_by_path);
    let example_root_paths: HashSet<&str> = ws
        .packages
        .iter()
        .flat_map(|p| p.targets.iter())
        .filter(|t| is_example_target(t))
        .map(|t| t.src_path.as_str())
        .collect();

    let mut visited: HashSet<(usize, bool, Vec<String>)> = HashSet::new();
    let mut queue: VecDeque<(usize, bool, Vec<String>)> = VecDeque::new();
    for (di, d) in ix.documents.iter().enumerate() {
        let Some(pkg) = ws.package_of(&d.path) else {
            continue;
        };
        if input.config.excluded(&d.path) {
            continue;
        }
        let is_ex_root = example_root_paths.contains(d.path.as_str());
        let standard = ws.in_package(&d.path).starts_with("examples/");
        let under_ex_target =
            target_of(pkg, &d.path).is_some_and(|ti| is_example_target(&pkg.targets[ti]));
        if is_ex_root {
            if !normal_docs.contains(&di) {
                example_only[di] = true;
            }
            if visited.insert((di, true, Vec::new())) {
                queue.push_back((di, true, Vec::new()));
            }
        } else if (standard || under_ex_target) && !normal_docs.contains(&di) {
            example_only[di] = true;
            let own_dir = d.path.ends_with("/mod.rs") || d.path.ends_with("/main.rs");
            if visited.insert((di, own_dir, Vec::new())) {
                queue.push_back((di, own_dir, Vec::new()));
            }
        }
    }

    let push_missing = |list: &mut Vec<String>, msg: String| {
        if !list.contains(&msg) {
            list.push(msg);
        }
    };

    while let Some((di, own_dir, file_mod_path)) = queue.pop_front() {
        let path = ix.documents[di].path.as_str();
        let Some(text) = (input.read)(path) else {
            continue;
        };
        let mods = out_of_line_mods(path, &text, own_dir, true);
        if example_only[di] {
            texts.entry(di).or_insert(text);
        }
        for decl in mods {
            let mut full_mod_path = file_mod_path.clone();
            full_mod_path.extend(decl.mod_path.iter().cloned());
            let mut matched_doc: Option<(usize, String, bool)> = None;
            for (cand, child_own_dir) in &decl.candidates {
                if let Some(&cand_di) = doc_by_path.get(cand.as_str()) {
                    matched_doc = Some((cand_di, cand.clone(), *child_own_dir));
                    break;
                }
            }
            if let Some((cand_di, cand, child_own_dir)) = matched_doc {
                if input.config.excluded(&cand) {
                    push_missing(
                        &mut missing_submodules,
                        format!("example:{cand} (atlas.toml exclude로 제외됨)"),
                    );
                    continue;
                }
                if normal_docs.contains(&cand_di) {
                    // Shared helper with a normal target: keep it in the normal graph/tests and
                    // link its full declared module path for alias-safe reference resolution.
                    if let Some(pkg) = ws.package_of(path) {
                        shared_mod_links.push((pkg.name.clone(), full_mod_path, cand_di));
                    }
                    if (input.read)(&cand).is_none() {
                        push_missing(
                            &mut missing_submodules,
                            format!("example:{cand} (소스를 읽지 못함)"),
                        );
                    }
                    continue;
                }
                example_only[cand_di] = true;
                if visited.insert((cand_di, child_own_dir, full_mod_path.clone())) {
                    queue.push_back((cand_di, child_own_dir, full_mod_path));
                }
            } else if let Some((excl, _)) = decl
                .candidates
                .iter()
                .find(|(cand, _)| input.config.excluded(cand))
            {
                push_missing(
                    &mut missing_submodules,
                    format!("example:{excl} (atlas.toml exclude로 제외됨)"),
                );
            } else if !decl.has_cfg {
                let expected = decl
                    .candidates
                    .first()
                    .map_or(decl.name.as_str(), |(p, _)| p.as_str());
                let full_name = full_mod_path.join("::");
                push_missing(
                    &mut missing_submodules,
                    format!("example:{expected} (하위 모듈 {full_name}가 SCIP 색인에 없음)"),
                );
            }
        }
    }

    let skip_from_graph = example_only.clone();
    ExampleDocs {
        skip_from_graph,
        example_only,
        texts,
        shared_mod_links,
        missing_submodules,
    }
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
    defs_in_doc: &HashMap<usize, Vec<usize>>,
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
        let Some(cands) = defs_in_doc.get(shared_di) else {
            continue;
        };
        let mut hits = cands.iter().copied().filter(|&def_i| {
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
                    if example_docs.example_only[di] && !example_docs.texts.contains_key(&di) {
                        missing.push(format!("example:{} (소스를 읽지 못함)", t.src_path));
                    } else {
                        active_roots.push((pkg_idx, di));
                        root_doc_set.insert(di);
                    }
                }
            }
        }
    }

    // Any discovered example helper file present in SCIP whose source could not be read, or any
    // missing/excluded unconditional submodule of an example target, makes example root collection
    // incomplete.
    for (di, &is_ex) in example_docs.example_only.iter().enumerate() {
        if is_ex && !example_docs.texts.contains_key(&di) {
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

    // Collect function definitions inside all example-only documents (skipping #[test] / #[cfg(test)]).
    let mut ex_defs: Vec<ExDef> = Vec::new();
    let mut ex_uses: HashMap<usize, Vec<(String, Vec<String>)>> = HashMap::new();
    for (di, &is_ex) in example_docs.example_only.iter().enumerate() {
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

    let mut ctx_defs_in_doc: HashMap<usize, Vec<usize>> = HashMap::new();
    if !example_docs.shared_mod_links.is_empty() {
        for (i, d) in ctx.defs.iter().enumerate() {
            ctx_defs_in_doc.entry(d.doc).or_default().push(i);
        }
    }

    // Build outgoing references for each example function.
    let mut ex_out: Vec<Vec<ExEdge>> = vec![Vec::new(); ex_defs.len()];
    let mut pkg_linkable_cache: HashMap<usize, Option<HashSet<&str>>> = HashMap::new();
    for (di, &is_ex) in example_docs.example_only.iter().enumerate() {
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
        let shared_links = example_docs.shared_mod_links.as_slice();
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

            // 2. Resolve to graph or test-only definitions in `ctx`, with alias fallback for
            //    helpers shared with normal modules under a different `#[path]` module name.
            if !shadowed_by_ex {
                let resolved = ctx.resolve(&r.symbol, di, r.at).or_else(|| {
                    resolve_shared_alias(&r.symbol, shared_links, ctx, &ctx_defs_in_doc)
                });
                if let Some(to) = resolved {
                    match ctx.defs[to].role {
                        Role::Graph => ex_out[from].push(ExEdge::Graph(to)),
                        Role::TestOnly => ex_out[from].push(ExEdge::TestOnly(to)),
                        Role::Test => {}
                    }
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

    let sorted = |list: Vec<&str>| {
        let mut out: Vec<String> = list.into_iter().map(String::from).collect();
        out.sort();
        out
    };

    match view.nowhere_reach(test_root_refs.as_deref(), example_root_refs.as_deref()) {
        NowhereReach::Complete {
            test_only,
            example_only,
            test_and_example,
            unreached,
        } => {
            let test_only_functions = sorted(test_only);
            let example_only_functions = sorted(example_only);
            let test_and_example_functions = sorted(test_and_example);
            let unreached_functions = sorted(unreached);
            NowhereBreakdown {
                scope: ReachScope::Complete,
                test_roots: test_roots.as_ref().map(Vec::len),
                example_targets: example_roots.example_targets,
                example_roots: example_roots.roots.as_ref().map(Vec::len),
                test_only: Some(test_only_functions.len()),
                example_only: Some(example_only_functions.len()),
                test_and_example: Some(test_and_example_functions.len()),
                unreached: Some(unreached_functions.len()),
                test_only_functions: Some(test_only_functions),
                example_only_functions: Some(example_only_functions),
                test_and_example_functions: Some(test_and_example_functions),
                unreached_functions: Some(unreached_functions),
                missing_roots: Vec::new(),
            }
        }
        NowhereReach::Unknown => NowhereBreakdown {
            scope: ReachScope::Unknown,
            test_roots: test_roots.as_ref().map(Vec::len),
            example_targets: example_roots.example_targets,
            example_roots: example_roots.roots.as_ref().map(Vec::len),
            test_only: None,
            example_only: None,
            test_and_example: None,
            unreached: None,
            test_only_functions: None,
            example_only_functions: None,
            test_and_example_functions: None,
            unreached_functions: None,
            missing_roots,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn out_of_line_mods_matches_rust_module_file_layout() {
        // Crate root: demos/custom.rs
        let root_src = r#"
mod util;
mod inner {
    pub mod child;
    #[path = "x.rs"]
    pub mod pathed;
}
#[path = "pdir"]
mod pmod {
    pub mod pchild;
}
#[path = "alt/aliased.rs"]
mod aliased;
#[cfg(unix)]
mod unix_only;
#[cfg(test)]
mod tests;
"#;
        let root_mods = out_of_line_mods("crates/pkg/demos/custom.rs", root_src, true, true);
        type RootRow<'a> = (&'a str, Vec<(&'a str, bool)>, bool);
        let summary: Vec<RootRow<'_>> = root_mods
            .iter()
            .map(|m| {
                (
                    m.name.as_str(),
                    m.candidates.iter().map(|(p, d)| (p.as_str(), *d)).collect(),
                    m.has_cfg,
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                (
                    "util",
                    vec![
                        ("crates/pkg/demos/util.rs", false),
                        ("crates/pkg/demos/util/mod.rs", true),
                    ],
                    false,
                ),
                (
                    "inner::child",
                    vec![
                        ("crates/pkg/demos/inner/child.rs", false),
                        ("crates/pkg/demos/inner/child/mod.rs", true),
                    ],
                    false,
                ),
                (
                    "inner::pathed",
                    vec![("crates/pkg/demos/inner/x.rs", true)],
                    false,
                ),
                (
                    "pmod::pchild",
                    vec![
                        ("crates/pkg/demos/pdir/pchild.rs", false),
                        ("crates/pkg/demos/pdir/pchild/mod.rs", true),
                    ],
                    false,
                ),
                (
                    "aliased",
                    vec![("crates/pkg/demos/alt/aliased.rs", true)],
                    false,
                ),
                (
                    "unix_only",
                    vec![
                        ("crates/pkg/demos/unix_only.rs", false),
                        ("crates/pkg/demos/unix_only/mod.rs", true),
                    ],
                    true,
                ),
            ]
        );

        // Non-root plain module file: demos/sub.rs (own_dir_is_file_dir = false)
        let sub_src = r#"
mod leaf;
pub mod inner2 {
    pub mod nested;
    #[path = "z.rs"]
    pub mod pathed_nested;
}
#[path = "y.rs"]
pub mod top_pathed;
"#;
        let sub_mods = out_of_line_mods("crates/pkg/demos/sub.rs", sub_src, false, true);
        let sub_summary: Vec<(&str, Vec<(&str, bool)>)> = sub_mods
            .iter()
            .map(|m| {
                (
                    m.name.as_str(),
                    m.candidates.iter().map(|(p, d)| (p.as_str(), *d)).collect(),
                )
            })
            .collect();
        assert_eq!(
            sub_summary,
            vec![
                (
                    "leaf",
                    vec![
                        ("crates/pkg/demos/sub/leaf.rs", false),
                        ("crates/pkg/demos/sub/leaf/mod.rs", true),
                    ],
                ),
                (
                    "inner2::nested",
                    vec![
                        ("crates/pkg/demos/sub/inner2/nested.rs", false),
                        ("crates/pkg/demos/sub/inner2/nested/mod.rs", true),
                    ],
                ),
                (
                    "inner2::pathed_nested",
                    vec![("crates/pkg/demos/sub/inner2/z.rs", true)],
                ),
                ("top_pathed", vec![("crates/pkg/demos/y.rs", true)]),
            ]
        );

        // File loaded via #[path = "alt/aliased.rs"] (own_dir_is_file_dir = true)
        let aliased_mods = out_of_line_mods(
            "crates/pkg/demos/alt/aliased.rs",
            "pub mod sib;",
            true,
            true,
        );
        assert_eq!(
            aliased_mods[0].candidates,
            vec![
                ("crates/pkg/demos/alt/sib.rs".to_string(), false),
                ("crates/pkg/demos/alt/sib/mod.rs".to_string(), true),
            ]
        );
    }
}
