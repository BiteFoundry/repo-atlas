//! Builds repo-atlas data (docs/DATA-SCHEMA.md) from a Rust workspace: the SCIP index that
//! `rust-analyzer scip` writes, `cargo metadata` and the source files.
//!
//! - functions: every function or method with a body in a workspace package, outside test code
//! - edges: a reference to a function inside another function's body is a `call`; a call through a
//!   workspace trait method becomes a `dyn` edge to each implementation (`conf: inferred`)
//! - tests: `#[test]` functions; their entry is what they call, through test-only helpers
//! - hub: functions called from many places
//! - commands: each binary's `main` (framework adapters come in a later step)
//!
//! The same index and sources always give the same data.
#![forbid(unsafe_code)]

pub mod git;
pub mod index;
pub mod source;
pub mod symbol;
pub mod workspace;

use atlas_model::schema::{
    Atlas, Base, BaseCommit, Command, Confidence, Crate, Edge, EdgeKind, Function, Hub, Policy,
    Repo, Test,
};
use index::{Index, Kind, Pos, Range};
use indexmap::IndexMap;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use symbol::Symbol;
use workspace::Workspace;

/// What to build from. `read` returns a source file by its path relative to the workspace root.
pub struct Input<'a> {
    pub index: &'a Index,
    pub workspace: &'a Workspace,
    pub read: &'a dyn Fn(&str) -> Option<String>,
    pub repo: Repo,
    pub commit: BaseCommit,
}

/// Numbers about the result, for judging its quality (BUILD-GUIDE 6장).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildReport {
    pub files: usize,
    pub functions: usize,
    pub edges: IndexMap<String, usize>,
    pub inferred_edges: usize,
    pub commands: usize,
    pub tests: usize,
    pub tests_without_entry: usize,
    pub summary_missing: usize,
    /// a function is a hub from this many call sites
    pub hub_threshold: u64,
    pub hubs: Vec<String>,
    /// trait methods declared without a body (calls to them become `dyn` edges)
    pub trait_declarations: usize,
    /// definitions skipped because their text could not be cut from the source
    pub unreadable: Vec<String>,
}

/// Fewest call sites for a hub, and the share of called functions above it at most.
const HUB_MIN: u64 = 5;
const HUB_SHARE: f64 = 0.02;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// part of the call graph
    Graph,
    /// a `#[test]` function
    Test,
    /// other code that only tests use
    TestOnly,
}

#[derive(Debug)]
struct Def {
    symbol: String,
    sym: Symbol,
    doc: usize,
    range: Range,
    item: source::Item,
    role: Role,
    integration: bool,
}

fn is_test_attr(attrs: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"#\[\s*(?:[A-Za-z_][\w]*::)*test\b").expect("pattern"))
        .is_match(attrs)
}

fn is_cfg_test(attrs: &str) -> bool {
    attrs
        .split_whitespace()
        .collect::<String>()
        .contains("cfg(test)")
}

/// Last path segment, generics dropped: `crate::Store<T>` → `Store`.
fn trait_name(t: &str) -> &str {
    let t = symbol::short_type(t);
    t.rsplit("::").next().unwrap_or(t)
}

fn default_policy() -> Policy {
    Policy {
        full_run_paths: vec![
            r"(^|/)(Cargo\.lock|Cargo\.toml|build\.rs)$".into(),
            r"\.proto$".into(),
            r"(^|/)migrations/".into(),
        ],
        full_run_label: Some("Cargo.lock, Cargo.toml, build.rs, .proto, migrations".into()),
    }
}

/// The directory part two paths share, in segments.
fn shared_dirs(a: &str, b: &str) -> usize {
    a.split('/')
        .zip(b.split('/'))
        .take_while(|(x, y)| x == y)
        .count()
}

pub fn extract(input: &Input) -> (Atlas, BuildReport) {
    let ix = input.index;
    let ws = input.workspace;
    let members: HashSet<&str> = ws.packages.iter().map(|p| p.name.as_str()).collect();
    let mut report = BuildReport::default();

    // 1. definitions in workspace files
    let mut test_modules: Vec<String> = Vec::new();
    let mut texts: Vec<Option<String>> = Vec::with_capacity(ix.documents.len());
    let mut skip_doc = vec![false; ix.documents.len()];
    for (di, d) in ix.documents.iter().enumerate() {
        let inner = ws.in_package(&d.path);
        let outside = ws.package_of(&d.path).is_none()
            || ["benches/", "examples/"]
                .iter()
                .any(|p| inner.starts_with(p))
            || inner == "build.rs";
        skip_doc[di] = outside;
        texts.push(if outside { None } else { (input.read)(&d.path) });
    }
    report.files = skip_doc.iter().filter(|s| !**s).count();
    for (di, d) in ix.documents.iter().enumerate() {
        let Some(text) = &texts[di] else { continue };
        let lines: Vec<&str> = text.lines().collect();
        for def in &d.defs {
            if ix.kind(&def.symbol) == Kind::Module
                && def.symbol.ends_with('/')
                && let Some(it) = source::cut(&lines, def.range)
                && is_cfg_test(&it.attrs)
            {
                test_modules.push(def.symbol.clone());
            }
        }
    }
    let mut defs: Vec<Def> = Vec::new();
    for (di, d) in ix.documents.iter().enumerate() {
        let Some(text) = &texts[di] else { continue };
        let lines: Vec<&str> = text.lines().collect();
        let integration = ws.in_package(&d.path).starts_with("tests/");
        for def in &d.defs {
            if !ix.kind(&def.symbol).is_function() {
                continue;
            }
            let Some(sym) = Symbol::parse(&def.symbol) else {
                continue;
            };
            if !members.contains(sym.package.as_str()) {
                continue;
            }
            let Some(item) = source::cut(&lines, def.range) else {
                report
                    .unreadable
                    .push(format!("{}:{}", d.path, def.at.line + 1));
                continue;
            };
            if !item.code.trim_end().ends_with('}') {
                report.trait_declarations += 1;
                continue;
            }
            let role = if is_test_attr(&item.attrs) {
                Role::Test
            } else if integration
                || test_modules
                    .iter()
                    .any(|m| def.symbol.starts_with(m.as_str()))
                || is_cfg_test(&item.attrs)
            {
                Role::TestOnly
            } else {
                Role::Graph
            };
            defs.push(Def {
                symbol: def.symbol.clone(),
                sym,
                doc: di,
                range: def.range,
                item,
                role,
                integration,
            });
        }
    }

    // 2. ids: the symbol's path; a path several files define in the graph gets the file appended
    let mut by_path: HashMap<String, usize> = HashMap::new();
    for d in defs.iter().filter(|d| d.role == Role::Graph) {
        *by_path.entry(d.sym.path()).or_default() += 1;
    }
    let ids: Vec<String> = defs
        .iter()
        .map(|d| {
            let p = d.sym.path();
            if by_path.get(&p).is_some_and(|&n| n > 1) {
                format!("{p}@{}", ix.documents[d.doc].path)
            } else {
                p
            }
        })
        .collect();
    let mut by_symbol: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, d) in defs.iter().enumerate() {
        by_symbol.entry(d.symbol.as_str()).or_default().push(i);
    }
    // trait (name, method) → implementations in the graph
    let mut impls: HashMap<(&str, &str), Vec<usize>> = HashMap::new();
    for (i, d) in defs.iter().enumerate() {
        if d.role == Role::Graph
            && let (Some((_, Some(tr))), Some(m)) = (d.sym.impl_of(), d.sym.method())
        {
            impls.entry((trait_name(tr), m)).or_default().push(i);
        }
    }

    // 3. references → calls, by the innermost function around them
    let mut per_doc: Vec<Vec<usize>> = vec![Vec::new(); ix.documents.len()];
    for (i, d) in defs.iter().enumerate() {
        per_doc[d.doc].push(i);
    }
    for v in &mut per_doc {
        v.sort_by_key(|&i| (defs[i].range.start, std::cmp::Reverse(defs[i].range.end)));
    }
    let enclosing = |doc: usize, at: Pos| -> Option<usize> {
        let v = &per_doc[doc];
        let n = v.partition_point(|&i| defs[i].range.start <= at);
        v[..n]
            .iter()
            .rev()
            .copied()
            .find(|&i| defs[i].range.contains(at))
    };
    let resolve = |symbol: &str, doc: usize| -> Option<usize> {
        let c = by_symbol.get(symbol)?;
        if c.len() == 1 {
            return Some(c[0]);
        }
        let here = &ix.documents[doc].path;
        c.iter().copied().max_by_key(|&i| {
            (
                defs[i].doc == doc,
                shared_dirs(&ix.documents[defs[i].doc].path, here),
                std::cmp::Reverse(i),
            )
        })
    };
    // per function: (target, kind) in source order
    let mut out: Vec<Vec<(usize, EdgeKind)>> = vec![Vec::new(); defs.len()];
    let mut sites: Vec<u64> = vec![0; defs.len()];
    for (di, d) in ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        for r in &d.refs {
            let Some(from) = enclosing(di, r.at) else {
                continue;
            };
            if let Some(to) = resolve(&r.symbol, di) {
                if to != from && defs[to].role != Role::Test {
                    out[from].push((to, EdgeKind::Call));
                    if defs[from].role == Role::Graph {
                        sites[to] += 1;
                    }
                }
                if ix.kind(&r.symbol) != Kind::TraitMethod {
                    continue;
                }
            }
            if ix.kind(&r.symbol) == Kind::TraitMethod
                && let Some(sym) = Symbol::parse(&r.symbol)
                && members.contains(sym.package.as_str())
                && let (Some(tr), Some(m)) = (sym.owner_type(), sym.method())
                && let Some(list) = impls.get(&(trait_name(tr), m))
            {
                for &to in list {
                    if to != from {
                        out[from].push((to, EdgeKind::Dyn));
                    }
                }
            }
        }
    }

    // 4. records
    let graph: Vec<usize> = (0..defs.len())
        .filter(|&i| defs[i].role == Role::Graph)
        .collect();
    let mut called: Vec<u64> = graph.iter().map(|&i| sites[i]).filter(|&n| n > 0).collect();
    called.sort_unstable_by(|a, b| b.cmp(a));
    let top = (((called.len() as f64) * HUB_SHARE) as usize).max(1);
    let threshold = called
        .get(top - 1)
        .or(called.last())
        .copied()
        .unwrap_or(0)
        .max(HUB_MIN);
    report.hub_threshold = threshold;

    // names: `Type::method` or `function`; when several functions show the same name, the trait
    // goes after a trait method and the module in front of anything else (`build::execute`)
    let mut names: Vec<String> = graph.iter().map(|&i| defs[i].sym.display()).collect();
    let mut seen_names: HashMap<&str, usize> = HashMap::new();
    for n in &names {
        *seen_names.entry(n.as_str()).or_default() += 1;
    }
    let shared: HashSet<String> = seen_names
        .into_iter()
        .filter(|(_, c)| *c > 1)
        .map(|(n, _)| n.to_string())
        .collect();
    for (k, &i) in graph.iter().enumerate() {
        if !shared.contains(&names[k]) {
            continue;
        }
        let sym = &defs[i].sym;
        if let Some((_, Some(tr))) = sym.impl_of() {
            // `LineRange::from (From<Range<usize>>)`
            names[k] = format!("{} ({tr})", names[k]);
        } else if let Some(m) = sym.module() {
            names[k] = format!("{m}::{}", names[k]);
        }
    }

    let mut functions = Vec::with_capacity(graph.len());
    for (k, &i) in graph.iter().enumerate() {
        let d = &defs[i];
        let summary = ix
            .symbols
            .get(&d.symbol)
            .and_then(|s| s.doc.as_deref())
            .and_then(source::first_sentence);
        if summary.is_none() {
            report.summary_missing += 1;
        }
        let hub = (sites[i] >= threshold).then_some(Hub { callers: sites[i] });
        if hub.is_some() {
            report.hubs.push(ids[i].clone());
        }
        functions.push(Function {
            id: ids[i].clone(),
            symbol: Some(d.symbol.clone()),
            krate: d.sym.package.clone(),
            name: names[k].clone(),
            file: ix.documents[d.doc].path.clone(),
            line: d.item.line,
            summary,
            keywords: None,
            hash: atlas_model::hash::body_hash(&d.item.code),
            code: d.item.code.clone(),
            hub,
            note: None,
        });
    }

    let mut edges = Vec::new();
    for &i in &graph {
        let mut seen = HashSet::new();
        for &(to, kind) in &out[i] {
            if defs[to].role != Role::Graph || !seen.insert(to) {
                continue;
            }
            let conf = (kind == EdgeKind::Dyn).then_some(Confidence::Inferred);
            report.inferred_edges += usize::from(conf.is_some());
            *report.edges.entry(kind.as_str().to_string()).or_default() += 1;
            edges.push(Edge {
                from: ids[i].clone(),
                to: ids[to].clone(),
                kind,
                cond: None,
                via: None,
                conf,
            });
        }
    }

    let mut tests = Vec::new();
    for (i, d) in defs.iter().enumerate() {
        if d.role != Role::Test {
            continue;
        }
        // what the test reaches through test-only helpers
        let (mut entry, mut seen, mut stack) = (Vec::new(), HashSet::from([i]), vec![i]);
        while let Some(f) = stack.pop() {
            for &(to, _) in &out[f] {
                if !seen.insert(to) {
                    continue;
                }
                match defs[to].role {
                    Role::Graph => entry.push(ids[to].clone()),
                    Role::TestOnly => stack.push(to),
                    Role::Test => {}
                }
            }
        }
        report.tests_without_entry += usize::from(entry.is_empty());
        tests.push(Test {
            name: d.sym.crate_path(),
            krate: Some(d.sym.package.clone()),
            kind: Some(if d.integration { "통합" } else { "단위" }.into()),
            entry: Some(entry),
            since: None,
        });
    }

    let commands = bin_commands(ws, &functions);

    let used: HashSet<&str> = functions.iter().map(|f| f.krate.as_str()).collect();
    let crates = ws
        .packages
        .iter()
        .filter(|p| used.contains(p.name.as_str()))
        .map(|p| Crate {
            id: p.name.clone(),
            name: p.name.clone(),
        })
        .collect();

    report.functions = functions.len();
    report.commands = commands.len();
    report.tests = tests.len();
    let atlas = Atlas {
        schema: atlas_model::SCHEMA.into(),
        repo: input.repo.clone(),
        crates,
        base: Base {
            commit: input.commit.clone(),
            functions,
            edges,
            commands,
        },
        commits: None,
        tests: (!tests.is_empty()).then_some(tests),
        couplings: None,
        policy: Some(default_policy()),
        ui: None,
    };
    (atlas, report)
}

/// The data as the CLI writes it: one-space indentation and a final newline, the same text as
/// `atlas_engine::golden::to_text`.
pub fn to_text(atlas: &Atlas) -> String {
    let mut buf = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(
        &mut buf,
        serde_json::ser::PrettyFormatter::with_indent(b" "),
    );
    atlas.serialize(&mut ser).expect("serializing to memory");
    let mut s = String::from_utf8(buf).expect("serde_json writes UTF-8");
    s.push('\n');
    s
}

/// One command per binary target: its `main`.
fn bin_commands(ws: &Workspace, functions: &[Function]) -> Vec<Command> {
    let mut out = Vec::new();
    for p in &ws.packages {
        for t in p
            .targets
            .iter()
            .filter(|t| t.kind.iter().any(|k| k == "bin"))
        {
            let Some(main) = functions.iter().find(|f| {
                f.file == t.src_path && f.symbol.as_deref().is_some_and(|s| s.ends_with(" main()."))
            }) else {
                continue;
            };
            out.push(Command {
                id: format!("bin:{}", t.name),
                group: "실행 파일".into(),
                verb: "BIN".into(),
                label: t.name.clone(),
                root: main.id.clone(),
                desc: p.description.clone(),
                reg: Some(format!("{}:{}", t.src_path, main.line)),
            });
        }
    }
    out
}
