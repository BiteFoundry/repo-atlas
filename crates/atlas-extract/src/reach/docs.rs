use crate::{Input, syntax, target_of, workspace};
use std::collections::{HashMap, HashSet, VecDeque};

/// SCIP documents belonging to Cargo `example` targets (standard `examples/` or custom manifest
/// paths and their out-of-line submodules). Example-only files are kept out of the public call
/// graph while their source texts are retained for example reachability tracing; helpers shared
/// with normal targets (`lib`/`bin`/`test`) remain in the normal graph/test pipeline.
pub(crate) struct ExampleDocs {
    /// Example-only documents whose functions are collected as `ExDef`s.
    pub example_only: Vec<bool>,
    /// Source and parsed facts for `example_only` documents.
    pub sources: HashMap<usize, (String, Option<syntax::Syntax>)>,
    /// Out-of-line `mod` declarations inside example targets that resolve to a normal/shared
    /// document: `(package_name, full_module_path_segments, shared_doc_idx)`.
    pub shared_mod_links: Vec<(String, Vec<String>, usize)>,
    /// Missing, excluded, or unreadable submodules discovered along example target module trees.
    pub missing_submodules: Vec<String>,
}

pub(super) fn is_example_target(t: &workspace::Target) -> bool {
    t.kind.iter().any(|k| k == "example")
}

fn is_bench_target(t: &workspace::Target) -> bool {
    t.kind.iter().any(|k| k == "bench")
}

pub(super) struct ModDecl {
    /// Candidate file paths `(path, own_dir_is_file_dir)` matching Rust's module layout rules.
    pub(super) candidates: Vec<(String, bool)>,
    /// Module path segments from the declaring file's module scope (e.g. `["inner", "child"]`).
    mod_path: Vec<String>,
    /// Whether this `mod` or any enclosing inline `mod` carries `#[cfg(...)]`.
    pub(super) has_cfg: bool,
    /// Human-readable module path (`inner::child`) for diagnostics.
    pub(super) name: String,
}

/// Resolve declarations relative to this target's root and enclosing inline modules.
pub(super) fn out_of_line_mods(
    file_path: &str,
    facts: Option<&syntax::Syntax>,
    own_dir_is_file_dir: bool,
    skip_cfg_test: bool,
) -> impl Iterator<Item = ModDecl> {
    use crate::normalize_rel_path;
    use syntax::ModuleGate;

    let (file_dir, base) = file_path.rsplit_once('/').unwrap_or(("", file_path));
    let stem = base.strip_suffix(".rs").unwrap_or(base);
    let plain_dir = if own_dir_is_file_dir || stem == "mod" {
        file_dir.to_string()
    } else {
        normalize_rel_path(file_dir, stem)
    };
    facts
        .into_iter()
        .flat_map(|s| &s.out_of_line_mods)
        .filter_map(move |m| {
            let gate = m.reach_gate?;
            if skip_cfg_test && gate == ModuleGate::Test {
                return None;
            }
            let mut dir = plain_dir.clone();
            for (depth, (name, path)) in m.inline_parents.iter().enumerate() {
                dir = match path {
                    Some(path) => {
                        normalize_rel_path(if depth == 0 { file_dir } else { &dir }, path)
                    }
                    None => normalize_rel_path(&dir, name),
                };
            }
            let path_dir = if m.inline_parents.is_empty() {
                file_dir
            } else {
                &dir
            };
            let candidates = match &m.path {
                Some(path) => vec![(normalize_rel_path(path_dir, path), true)],
                None => vec![
                    (normalize_rel_path(&dir, &format!("{}.rs", m.name)), false),
                    (
                        normalize_rel_path(&dir, &format!("{}/mod.rs", m.name)),
                        true,
                    ),
                ],
            };
            let mod_path: Vec<_> = m
                .inline_parents
                .iter()
                .map(|(name, _)| name.clone())
                .chain(std::iter::once(m.name.clone()))
                .collect();
            Some(ModDecl {
                candidates,
                name: mod_path.join("::"),
                mod_path,
                has_cfg: gate != ModuleGate::Always,
            })
        })
}

fn normal_files(input: &Input, mut add: impl FnMut(usize, bool)) {
    let ws = input.workspace;
    let ix = input.index;
    let example_root_dirs: HashSet<&str> = ws
        .packages
        .iter()
        .flat_map(|p| p.targets.iter())
        .filter(|t| is_example_target(t))
        .map(|t| t.src_path.rsplit_once('/').map_or("", |(d, _)| d))
        .collect();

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
            let own_dir = d.path.ends_with("/mod.rs")
                || d.path.ends_with("/lib.rs")
                || d.path.ends_with("/main.rs")
                || pkg
                    .targets
                    .iter()
                    .any(|t| !is_example_target(t) && t.src_path == d.path);
            add(di, own_dir);
        }
    }
}

/// Discovers SCIP documents owned by non-example targets (`lib`, `bin`, `test`, `proc-macro`,
/// `cdylib`, `staticlib`, …) by walking their Rust module trees plus standard `tests/` and
/// uncontested `src/` files, so helpers shared with normal modules are never removed from the
/// public graph or test helpers.
fn discover_normal_docs(
    input: &Input,
    doc_by_path: &HashMap<&str, usize>,
    syntax: &[Option<syntax::Syntax>],
) -> HashSet<usize> {
    let ix = input.index;
    let ws = input.workspace;
    let mut normal = HashSet::new();
    let mut visited: HashSet<(usize, bool)> = HashSet::new();
    let mut queue: VecDeque<(usize, bool)> = VecDeque::new();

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

    normal_files(input, |di, own_dir| {
        normal.insert(di);
        if visited.insert((di, own_dir)) {
            queue.push_back((di, own_dir));
        }
    });
    while let Some((di, own_dir)) = queue.pop_front() {
        let path = ix.documents[di].path.as_str();
        for decl in out_of_line_mods(path, syntax[di].as_ref(), own_dir, false) {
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

fn example_files(
    input: &Input,
    normal_docs: &HashSet<usize>,
    example_only: &mut [bool],
    mut add: impl FnMut(usize, bool),
) {
    let ws = input.workspace;
    let ix = input.index;
    let example_root_paths: HashSet<&str> = ws
        .packages
        .iter()
        .flat_map(|p| p.targets.iter())
        .filter(|t| is_example_target(t))
        .map(|t| t.src_path.as_str())
        .collect();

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
            add(di, true);
        } else if (standard || under_ex_target) && !normal_docs.contains(&di) {
            example_only[di] = true;
            let own_dir = d.path.ends_with("/mod.rs") || d.path.ends_with("/main.rs");
            add(di, own_dir);
        }
    }
}

/// Finds all SCIP documents belonging to Cargo examples (both standard `examples/` paths and
/// custom `[[example]] path = ...` targets, plus their nested inline/out-of-line `mod` helper
/// files), keeping helpers shared with normal targets in the public graph/test pipeline.
pub(crate) fn find_example_docs(
    input: &Input,
    texts: &[Option<String>],
    syntax: &[Option<syntax::Syntax>],
) -> ExampleDocs {
    let ix = input.index;
    let ws = input.workspace;
    let mut example_only = vec![false; ix.documents.len()];
    let mut shared_mod_links: Vec<(String, Vec<String>, usize)> = Vec::new();
    let mut missing_submodules: Vec<String> = Vec::new();
    let doc_by_path = super::document_paths(input);
    let normal_docs = discover_normal_docs(input, &doc_by_path, syntax);
    let mut visited: HashSet<(usize, bool, Vec<String>)> = HashSet::new();
    let mut queue: VecDeque<(usize, bool, Vec<String>)> = VecDeque::new();
    example_files(input, &normal_docs, &mut example_only, |di, own_dir| {
        if visited.insert((di, own_dir, Vec::new())) {
            queue.push_back((di, own_dir, Vec::new()));
        }
    });

    let push_missing = |list: &mut Vec<String>, msg: String| {
        if !list.contains(&msg) {
            list.push(msg);
        }
    };

    while let Some((di, own_dir, file_mod_path)) = queue.pop_front() {
        let path = ix.documents[di].path.as_str();
        for decl in out_of_line_mods(path, syntax[di].as_ref(), own_dir, true) {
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
                    if texts[cand_di].is_none() {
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

    ExampleDocs {
        example_only,
        sources: HashMap::new(),
        shared_mod_links,
        missing_submodules,
    }
}
