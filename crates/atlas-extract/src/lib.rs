//! Builds repo-atlas data (docs/DATA-SCHEMA.md) from a Rust workspace: the SCIP index that
//! `rust-analyzer scip` writes, `cargo metadata` and the source files.
//!
//! - functions: every function or method with a body in a workspace package, outside test code
//! - edges: a reference to a function inside another function's body is a `call`; a call through a
//!   workspace trait method becomes a `dyn` edge to each implementation (`conf: inferred`)
//! - tests: `#[test]` functions; their entry is what they call, through test-only helpers
//! - hub: functions called from many places
//! - commands and boundary edges: axum and actix-web routes (and their middleware), tonic service
//!   methods, clap subcommands (builder and derive), `#[wasm_bindgen]` and `#[no_mangle]` exports,
//!   periodic jobs (a spawned function looping on a timer), `spawn`, channels, HTTP and gRPC clients matched to routes and service methods (see
//!   [`adapters`]); each binary's `main` when nothing else covers it
//! - cond: the `if` condition or `match` arm a call sits in, as written
//!
//! The same index and sources always give the same data.
#![forbid(unsafe_code)]

mod adapters;
pub mod config;
pub mod git;
pub mod history;
pub mod index;
pub mod source;
pub mod statechart;
pub mod symbol;
pub mod syntax;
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
    pub config: &'a config::Config,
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
    /// files syn could not parse (their conditions and adapters are missing)
    pub unparsed: Vec<String>,
    /// `pub async fn` that nothing calls and no command starts from
    pub handler_candidates: Vec<String>,
    pub adapters: adapters::AdapterReport,
    /// commands in atlas.toml whose root function does not exist
    pub config_missing_roots: Vec<String>,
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
    /// where the name is written
    at: Pos,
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
            || inner == "build.rs"
            || input.config.excluded(&d.path);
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
    let mut syntax = Vec::with_capacity(ix.documents.len());
    for (di, t) in texts.iter().enumerate() {
        let s = t.as_deref().and_then(syntax::parse);
        if t.is_some() && s.is_none() {
            report.unparsed.push(ix.documents[di].path.clone());
        }
        syntax.push(s);
    }
    let mut defs: Vec<Def> = Vec::new();
    for (di, d) in ix.documents.iter().enumerate() {
        let Some(text) = &texts[di] else { continue };
        let lines: Vec<&str> = text.lines().collect();
        let integration = ws.in_package(&d.path).starts_with("tests/");
        let syn = syntax[di].as_ref();
        for def in &d.defs {
            // a function an attribute macro turns into a type keeps its body (actix-web's #[get])
            let written_as_fn = || syn.is_some_and(|s| s.is_fn_at(def.at));
            if !ix.kind(&def.symbol).is_function() && !written_as_fn() {
                continue;
            }
            let Some(sym) = Symbol::parse(&def.symbol) else {
                continue;
            };
            if !members.contains(sym.package.as_str()) {
                continue;
            }
            let range = syn
                .and_then(|s| s.narrow(def.at, def.range))
                .unwrap_or(def.range);
            let Some(item) = source::cut(&lines, range) else {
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
                at: def.at,
                range,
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

    // 3. adapters, then references → calls by the innermost function around them
    let ctx = Ctx::new(ix, ws, &defs, &ids, &by_symbol, syntax);
    let found = adapters::find(&ctx);

    let mut out: Vec<Vec<Site>> = vec![Vec::new(); defs.len()];
    let mut sites: Vec<u64> = vec![0; defs.len()];
    for (di, d) in ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        for r in &d.refs {
            let Some(from) = ctx.enclosing(di, r.at) else {
                continue;
            };
            if found.skip.contains(&(di, r.at)) {
                continue;
            }
            let cond = ctx.cond_at(di, r.at, from);
            if let Some(to) = ctx.resolve(&r.symbol, di) {
                if to != from && defs[to].role != Role::Test {
                    let spawned = found.spawn[di].iter().any(|s| s.contains(r.at));
                    let kind = if spawned {
                        EdgeKind::Spawn
                    } else {
                        EdgeKind::Call
                    };
                    out[from].push(Site {
                        to,
                        kind,
                        cond: cond.clone(),
                        via: None,
                        inferred: false,
                    });
                    if defs[from].role == Role::Graph && kind == EdgeKind::Call {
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
                        out[from].push(Site {
                            to,
                            kind: EdgeKind::Dyn,
                            cond: cond.clone(),
                            via: None,
                            inferred: true,
                        });
                    }
                }
            }
        }
    }
    for (from, site) in found.extra {
        out[from].push(site);
    }
    report.adapters = found.report;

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

    // one edge per (from, to): the first site's kind; a condition only when every site has one
    let mut edges = Vec::new();
    let mut incoming = vec![0usize; defs.len()];
    for &i in &graph {
        let mut order: Vec<usize> = Vec::new();
        let mut first: HashMap<usize, (&Site, bool)> = HashMap::new();
        for s in &out[i] {
            if defs[s.to].role != Role::Graph {
                continue;
            }
            match first.get_mut(&s.to) {
                Some((_, all_cond)) => *all_cond &= s.cond.is_some(),
                None => {
                    order.push(s.to);
                    first.insert(s.to, (s, s.cond.is_some()));
                }
            }
        }
        for to in order {
            let (s, all_cond) = first[&to];
            let conf = s.inferred.then_some(Confidence::Inferred);
            report.inferred_edges += usize::from(s.inferred);
            *report.edges.entry(s.kind.as_str().to_string()).or_default() += 1;
            incoming[to] += 1;
            edges.push(Edge {
                from: ids[i].clone(),
                to: ids[to].clone(),
                kind: s.kind,
                cond: if all_cond { s.cond.clone() } else { None },
                via: s.via.clone(),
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
            for s in &out[f] {
                let to = s.to;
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

    let mut commands = found.commands;
    commands.extend(bin_commands(ws, &functions));
    let fn_ids: HashSet<&str> = functions.iter().map(|f| f.id.as_str()).collect();
    for c in input.config.commands() {
        if fn_ids.contains(c.root.as_str()) {
            commands.push(c);
        } else {
            report
                .config_missing_roots
                .push(format!("{} → {}", c.id, c.root));
        }
    }
    let mut seen_cmd = HashSet::new();
    commands.retain(|c| seen_cmd.insert(c.id.clone()));
    let roots: HashSet<&str> = commands.iter().map(|c| c.root.as_str()).collect();
    for (k, &i) in graph.iter().enumerate() {
        let signature = defs[i]
            .item
            .code
            .lines()
            .find(|l| !l.trim_start().starts_with("#["))
            .unwrap_or("")
            .trim_start();
        let async_pub =
            signature.starts_with("pub async fn") || signature.starts_with("pub(crate) async fn");
        if async_pub && incoming[i] == 0 && !roots.contains(ids[i].as_str()) {
            report.handler_candidates.push(functions[k].id.clone());
        }
    }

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
    let cfg = input.config;
    let mut repo = input.repo.clone();
    if let Some(n) = &cfg.repo.name {
        repo.name = n.clone();
    }
    repo.badge = cfg.repo.badge.clone().or(repo.badge);
    repo.version = cfg.repo.version.clone().or(repo.version);
    let atlas = Atlas {
        schema: atlas_model::SCHEMA.into(),
        repo,
        crates,
        base: Base {
            commit: input.commit.clone(),
            functions,
            edges,
            commands,
        },
        commits: None,
        tests: (!tests.is_empty()).then_some(tests),
        couplings: cfg.couplings(),
        policy: Some(cfg.policy().unwrap_or_else(default_policy)),
        ui: cfg.ui(),
        statechart: None,
    };
    (atlas, report)
}

/// One place a function reaches another.
#[derive(Debug, Clone)]
pub(crate) struct Site {
    pub to: usize,
    pub kind: EdgeKind,
    pub cond: Option<String>,
    pub via: Option<String>,
    pub inferred: bool,
}

/// What the adapters look things up in.
pub(crate) struct Ctx<'a> {
    pub ix: &'a Index,
    pub ws: &'a Workspace,
    defs: &'a [Def],
    pub ids: &'a [String],
    by_symbol: &'a HashMap<&'a str, Vec<usize>>,
    pub syntax: Vec<Option<syntax::Syntax>>,
    /// per document: functions sorted by start
    per_doc: Vec<Vec<usize>>,
    /// per document: reference position → symbol
    refs_at: Vec<HashMap<Pos, &'a str>>,
    /// (document, name position) → function
    def_at: HashMap<(usize, Pos), usize>,
}

impl<'a> Ctx<'a> {
    fn new(
        ix: &'a Index,
        ws: &'a Workspace,
        defs: &'a [Def],
        ids: &'a [String],
        by_symbol: &'a HashMap<&'a str, Vec<usize>>,
        syntax: Vec<Option<syntax::Syntax>>,
    ) -> Self {
        let mut per_doc: Vec<Vec<usize>> = vec![Vec::new(); ix.documents.len()];
        let mut def_at = HashMap::new();
        for (i, d) in defs.iter().enumerate() {
            per_doc[d.doc].push(i);
            def_at.insert((d.doc, d.at), i);
        }
        for v in &mut per_doc {
            v.sort_by_key(|&i| (defs[i].range.start, std::cmp::Reverse(defs[i].range.end)));
        }
        let refs_at = ix
            .documents
            .iter()
            .map(|d| d.refs.iter().map(|r| (r.at, r.symbol.as_str())).collect())
            .collect();
        Self {
            ix,
            ws,
            defs,
            ids,
            by_symbol,
            syntax,
            per_doc,
            refs_at,
            def_at,
        }
    }

    /// The innermost function whose item holds `at`.
    pub fn enclosing(&self, doc: usize, at: Pos) -> Option<usize> {
        let v = &self.per_doc[doc];
        let n = v.partition_point(|&i| self.defs[i].range.start <= at);
        v[..n]
            .iter()
            .rev()
            .copied()
            .find(|&i| self.defs[i].range.contains(at))
    }

    /// The function a symbol names; with several (one per binary), the one nearest `doc`.
    pub fn resolve(&self, symbol: &str, doc: usize) -> Option<usize> {
        let c = self.by_symbol.get(symbol)?;
        if c.len() == 1 {
            return Some(c[0]);
        }
        let here = &self.ix.documents[doc].path;
        c.iter().copied().max_by_key(|&i| {
            (
                self.defs[i].doc == doc,
                shared_dirs(&self.ix.documents[self.defs[i].doc].path, here),
                std::cmp::Reverse(i),
            )
        })
    }

    pub fn is_graph(&self, i: usize) -> bool {
        self.defs[i].role == Role::Graph
    }

    pub fn symbol_at(&self, doc: usize, at: Pos) -> Option<&'a str> {
        self.refs_at[doc].get(&at).copied()
    }

    pub fn def_at(&self, doc: usize, at: Pos) -> Option<usize> {
        self.def_at
            .get(&(doc, at))
            .copied()
            .filter(|&i| self.is_graph(i))
    }

    /// Graph functions referenced inside `range`, with where, in source order.
    pub fn functions_in(&self, doc: usize, range: Range) -> Vec<(Pos, usize)> {
        let refs = &self.ix.documents[doc].refs;
        let start = refs.partition_point(|r| r.at < range.start);
        refs[start..]
            .iter()
            .take_while(|r| range.contains(r.at))
            .filter_map(|r| {
                self.resolve(&r.symbol, doc)
                    .filter(|&i| self.is_graph(i))
                    .map(|i| (r.at, i))
            })
            .collect()
    }

    /// The document a function is defined in.
    pub fn doc_of(&self, i: usize) -> usize {
        self.defs[i].doc
    }

    /// `Type::method` or the function's name.
    pub fn display(&self, i: usize) -> String {
        self.defs[i].sym.display()
    }

    pub fn code(&self, i: usize) -> &str {
        &self.defs[i].item.code
    }

    pub fn range(&self, i: usize) -> Range {
        self.defs[i].range
    }

    pub fn summary(&self, i: usize) -> Option<String> {
        self.ix
            .symbols
            .get(&self.defs[i].symbol)
            .and_then(|s| s.doc.as_deref())
            .and_then(source::first_sentence)
    }

    /// The condition label of the innermost `if` branch or `match` arm around `at` inside `func`.
    pub fn cond_at(&self, doc: usize, at: Pos, func: usize) -> Option<String> {
        let f = self.defs[func].range;
        self.syntax[doc]
            .as_ref()?
            .conds
            .iter()
            .filter(|c| c.range.contains(at) && f.start <= c.range.start && c.range.end <= f.end)
            .max_by_key(|c| c.range.start)
            .map(|c| c.label.clone())
    }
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
