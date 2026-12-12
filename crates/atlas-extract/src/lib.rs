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
//! - cond: the `if` condition or `match` arm a call sits in, as written; omitted when a
//!   caller–callee pair combines differing, mixed conditional/unconditional, or indistinguishable
//!   clipped conditions
//!
//! The same index and sources always give the same data.
#![forbid(unsafe_code)]

mod adapters;
mod callable;
mod callback;
pub mod cfg;
mod clap_builder;
pub mod conditions;
mod const_init;
mod context;
mod convert;
mod derive_call;
mod fnptr;
mod generic;
pub mod implicit_drop;
pub mod index;
mod mcp;
mod process;
mod reach;
pub mod source;
mod source_input;
pub mod statechart;
pub mod symbol;
pub mod syntax;
mod test_deps;
pub mod workspace;

pub use reach::{ExcludedCrate, ExcludedCrateReason, NowhereBreakdown, ReachScope};

use atlas_common::{config, mono_ir, par, source_input::SourceInput};
use atlas_model::schema::{
    Atlas, Base, BaseCommit, CallSite, Command, Confidence, Crate, Edge, EdgeKind, Function, Hub,
    Policy, Repo, Test, TestEntryCtx,
};
use index::{Index, Kind, Pos, Range, Sym};
use indexmap::IndexMap;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;
use symbol::Symbol;
use workspace::Workspace;

pub use derive_call::DerivedCalls;

/// What to build from. `read` returns a source file by its path relative to the workspace root.
pub struct Input<'a> {
    pub index: &'a Index,
    pub workspace: &'a Workspace,
    pub read: &'a dyn Fn(&str) -> Option<String>,
    pub repo: Repo,
    pub commit: BaseCommit,
    pub config: &'a config::Config,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PhaseTiming {
    pub phase: &'static str,
    pub wall_ms: f64,
    #[serde(flatten)]
    pub work: BTreeMap<&'static str, usize>,
}

impl PhaseTiming {
    fn empty(phase: &'static str) -> Self {
        Self {
            phase,
            ..Self::default()
        }
    }

    fn new(phase: &'static str, start: std::time::Instant, work: &[(&'static str, usize)]) -> Self {
        Self {
            phase,
            wall_ms: start.elapsed().as_secs_f64() * 1000.0,
            work: work.iter().copied().collect(),
        }
    }
}

/// Numbers about the result, for judging its quality (BUILD-GUIDE 6장).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildReport {
    pub timings: Vec<PhaseTiming>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_input: Option<SourceInput>,
    pub files: usize,
    pub functions: usize,
    pub edges: IndexMap<String, usize>,
    pub inferred_edges: usize,
    /// `inferred_edges` over all edges, to 4 decimals
    pub inferred_edge_ratio: f64,
    /// call expressions in the graph's functions, by what the index says they call
    pub call_sites: CallSites,
    /// field-level resolution of `call_sites.no_definition_derived` calls (D6)
    pub derived_calls: DerivedCalls,
    /// call expressions whose callee the index does not know (BUILD-GUIDE 6장): no symbol where
    /// the called name is written and no local there, or a workspace symbol nothing defines
    pub unresolved_calls: usize,
    /// `unresolved_calls` over `call_sites.total`, to 4 decimals
    pub unresolved_call_ratio: f64,
    /// raw SCIP unresolved calls separated from post-resolution derived calls and inactive cfg
    pub unresolved_call_breakdown: UnresolvedCallBreakdown,
    /// where the unresolved calls are: `file:line name`
    pub unresolved_call_sites: Vec<String>,
    /// Process execution locations with no statically resolved workspace target.
    pub unresolved_process_sites: Vec<String>,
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
    /// functions marked `libTrait`: methods of a trait from outside the workspace
    pub lib_trait_functions: usize,
    /// functions no command reaches, split by whether library code calls them (BUILD-GUIDE 6장)
    pub unreached: Unreached,
    /// documents in the SCIP index
    pub index_documents: usize,
    /// SCIP documents whose path falls in a workspace package folder
    pub matched_documents: usize,
    /// share of `tests_without_entry` that reference a workspace `const`, `static` or type
    pub tests_const_only: usize,
    /// graph functions reached from at least one command
    pub reached: usize,
    /// `reached` over `functions`, to 4 decimals
    pub reached_ratio: f64,
    /// workspace member packages reported by `cargo metadata`
    pub workspace_crates: usize,
    /// workspace crates present in the public graph (`atlas.crates.len()`)
    pub graph_crates: usize,
    /// workspace member crates absent from the public graph, with the observed reason
    pub excluded_crates: Vec<ExcludedCrate>,
    /// requested feature options vs observed indexer/compiler build conditions and provenance (D5)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build_conditions: Option<conditions::BuildConditions>,
    /// Cargo targets for which the CLI collected compiler evidence of implicit drops.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub implicit_drop_mir: Option<ImplicitDropMirReport>,
    /// Resolution coverage for the MIR units actually supplied to the extractor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub implicit_drop_resolution: Option<implicit_drop::AnalysisStats>,
}

/// Status of automatic stable `--emit=mir` collection for implicit `Drop` analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MirCollectionStatus {
    /// All eligible active product lib/bin targets produced MIR.
    Complete,
    /// At least one eligible target produced MIR and at least one failed.
    Partial,
    /// MIR collection was attempted for eligible targets, but none succeeded.
    Failed,
    /// MIR collection was not run (e.g., `--scip`, custom `--rust-analyzer`, multi-target config).
    Unavailable,
}

/// One active workspace product target whose MIR could not be collected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MirTargetFailure {
    pub package: String,
    pub target_name: String,
    pub kind: String,
    pub root_file: String,
    pub error: String,
}

/// Coverage report for automatic stable `--emit=mir` collection (attached to [`BuildReport`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImplicitDropMirReport {
    pub status: MirCollectionStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub targets_expected: usize,
    pub targets_collected: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub collected_targets: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub targets_failed: Vec<MirTargetFailure>,
    pub total_bytes: u64,
}

/// Functions no command reaches (`atlas_engine::Unreached`): `library` implement a trait from
/// outside the workspace (`libTrait`), `underLibrary` only such functions reach, `nowhere` the
/// rest, which `repo-atlas validate` reports as `fn_unreachable`. `outsideWorkspace` is the share
/// of `nowhere` in workspace library crates that nothing in the workspace depends on.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unreached {
    pub total: usize,
    pub library: usize,
    pub under_library: usize,
    pub nowhere: usize,
    /// the `library` functions by trait, most first
    pub library_traits: IndexMap<String, usize>,
    /// share of `nowhere` in workspace library crates that nothing in the workspace depends on
    /// (used outside the workspace)
    pub outside_workspace: usize,
    /// the workspace library crates counted in `outside_workspace`
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub outside_workspace_crates: Vec<String>,
    /// additional reachability of `nowhere` functions from tests (`tests[].entry`) and Cargo
    /// examples (`kind = "example"`)
    pub nowhere_breakdown: NowhereBreakdown,
}

/// Call expressions (`f(…)`, `x.m(…)`, outside macro arguments) in the graph's functions. A
/// tuple struct or enum variant built with call syntax (`Some(x)`) is not a call and is left out.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CallSites {
    pub total: usize,
    /// to a function defined in the index under a workspace package
    pub workspace: usize,
    /// to a symbol of another crate (std included)
    pub external: usize,
    /// to a local: a closure or function value in a variable or parameter
    pub local: usize,
    /// unresolved: no symbol where the called name is written and no local there (mostly code
    /// under a `cfg` that is off for this build, which rust-analyzer does not analyze)
    pub no_symbol: usize,
    /// unresolved: a workspace symbol nothing in the index defines (an impl a derive or another
    /// macro writes, code in a file the index leaves out)
    pub no_definition: usize,
    /// share of `no_definition` calling a `#[derive]`-generated impl of a standard derivable trait
    /// on a workspace type that carries that derive
    pub no_definition_derived: usize,
}

/// Separates raw SCIP unresolved call counts (`unresolved_calls`) from post-resolution derived
/// call analysis (`derived_calls`) and `#[cfg(...)]`-gated `no_symbol` sites.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnresolvedCallBreakdown {
    /// raw SCIP `no_definition` sites (matches `call_sites.no_definition`)
    pub raw_no_definition: usize,
    /// raw SCIP `no_definition` sites calling a `#[derive]`-generated std impl
    pub raw_no_definition_derived: usize,
    /// raw SCIP `no_definition` sites not matched as a derived std impl
    pub raw_no_definition_other: usize,
    /// derived sites fully explained by `derived_calls` (matches `derived_calls.resolved`)
    pub derived_resolved: usize,
    /// derived sites still partial or unresolved (`derived_calls.partial + derived_calls.unresolved`)
    pub derived_remaining: usize,
    /// raw SCIP `no_symbol` sites (matches `call_sites.no_symbol`)
    pub no_symbol: usize,
    /// share of `no_symbol` under a cfg known to be false for the indexed configuration
    pub no_symbol_inactive_cfg: usize,
    /// share of `no_symbol` whose enclosing cfg cannot be evaluated with the supplied metadata
    pub no_symbol_unknown_cfg: usize,
    /// all other `no_symbol` sites, including those under a cfg known to be true
    pub no_symbol_other: usize,
    /// calls still unresolved after subtracting `derived_resolved`
    /// (`no_symbol + raw_no_definition_other + derived_remaining`)
    pub remaining_after_derived: usize,
    /// `remaining_after_derived` over `call_sites.total`, to 4 decimals
    pub remaining_after_derived_ratio: f64,
}

/// `part / whole` to 4 decimals, 0 for an empty whole.
fn ratio(part: usize, whole: usize) -> f64 {
    if whole == 0 {
        return 0.0;
    }
    ((part as f64) / (whole as f64) * 10_000.0).round() / 10_000.0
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
    symbol: Sym,
    sym: Symbol,
    doc: usize,
    /// where the name is written
    at: Pos,
    range: Range,
    item: source::Item,
    role: Role,
    integration: bool,
    /// effective `#[cfg(...)]` gating this definition (from module chain, file, impl, and item)
    cfg: cfg::CfgExpr,
}

fn is_test_attr(attrs: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"#\[\s*(?:[A-Za-z_][\w]*::)*test\b").expect("pattern"))
        .is_match(attrs)
}

/// Built-in standard library traits that `#[derive(...)]` can generate impls for.
const STD_DERIVE_TRAITS: [&str; 9] = [
    "Clone",
    "Copy",
    "Debug",
    "Default",
    "Eq",
    "Hash",
    "Ord",
    "PartialEq",
    "PartialOrd",
];

type TypeKey = (String, String, String);

fn desc_prefix_key(descs: &[symbol::Desc]) -> String {
    let mut out = String::new();
    for d in descs {
        match d {
            symbol::Desc::Namespace(s) => {
                out.push_str(s);
                out.push('/');
            }
            symbol::Desc::Type(s) => {
                out.push_str(s);
                out.push('#');
            }
            symbol::Desc::Method(m, dis) => {
                out.push_str(m);
                out.push('(');
                out.push_str(dis);
                out.push_str(").");
            }
            symbol::Desc::Term(s) => {
                out.push_str(s);
                out.push('.');
            }
            symbol::Desc::Meta(s) => {
                out.push_str(s);
                out.push(':');
            }
            symbol::Desc::Macro(s) => {
                out.push_str(s);
                out.push('!');
            }
            symbol::Desc::TypeParam(s) => {
                out.push('[');
                out.push_str(s);
                out.push(']');
            }
            symbol::Desc::Param(s) => {
                out.push('(');
                out.push_str(s);
                out.push(')');
            }
        }
    }
    out
}

/// Collects the last path segment of every trait inside `#[derive(...)]` and
/// `#[cfg_attr(..., derive(...))]` on a struct, enum or union item.
fn derived_traits(code: &str) -> Vec<String> {
    fn from_derive(attr: &syn::Attribute, out: &mut Vec<String>) {
        let _ = attr.parse_nested_meta(|meta| {
            if let Some(seg) = meta.path.segments.last() {
                out.push(seg.ident.to_string());
            }
            Ok(())
        });
    }
    let attrs = match syn::parse_str::<syn::Item>(code) {
        Ok(syn::Item::Struct(s)) => s.attrs,
        Ok(syn::Item::Enum(e)) => e.attrs,
        Ok(syn::Item::Union(u)) => u.attrs,
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    for attr in &attrs {
        if attr.path().is_ident("derive") {
            from_derive(attr, &mut out);
        } else if attr.path().is_ident("cfg_attr") {
            let _ = attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("derive") {
                    let _ = meta.parse_nested_meta(|inner| {
                        if let Some(seg) = inner.path.segments.last() {
                            out.push(seg.ident.to_string());
                        }
                        Ok(())
                    });
                } else if meta.input.peek(syn::token::Paren) {
                    let content;
                    let _ = syn::parenthesized!(content in meta.input);
                    let _: proc_macro2::TokenStream = content.parse()?;
                } else if meta.input.peek(syn::Token![=]) {
                    let _ = meta.value()?.parse::<syn::Expr>();
                }
                Ok(())
            });
        }
    }
    out
}

/// Whether a signature or declaration head names a `const` or `static` item.
fn is_const_or_static_sig(sig: &str) -> bool {
    let before_eq = sig.split('=').next().unwrap_or(sig);
    let no_path = before_eq.replace("::", " ");
    let head = no_path.split(':').next().unwrap_or(&no_path);
    head.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|w| w == "const" || w == "static")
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

/// Where the code of `mod name;` declared in `file` lives, without `.rs`: `a/b.rs` → `a/b/name`,
/// `a/mod.rs` (also `lib.rs`, `main.rs`) → `a/name`. A `#[path]` is relative to the file's folder.
/// Both `<dir>.rs` and `<dir>/mod.rs`, and files under `<dir>/`, are the module's code.
fn test_module_dir(file: &str, name: &str, path: Option<&str>) -> String {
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

/// Whether the call at `(doc, at)` is a method call whose receiver is `self` (`self.m(…)`).
fn is_self_call(ctx: &Ctx, doc: usize, at: Pos) -> bool {
    let Some(call) = ctx.call_at(doc, at) else {
        return false;
    };
    if !call.method {
        return false;
    }
    let mut recv = call.recv.as_ref();
    while let Some(syntax::Shape::Ref(inner)) = recv {
        recv = Some(inner);
    }
    let Some(syntax::Shape::Local(pos)) = recv else {
        return false;
    };
    let d = &ctx.ix.documents[doc];
    let i = d.local_occ.partition_point(|(q, _, _)| q < pos);
    d.local_occ
        .get(i)
        .filter(|(q, _, _)| q == pos)
        .and_then(|(_, sym, _)| d.local_info.get(sym))
        .is_some_and(|info| info.kind == index::LocalKind::SelfParam)
}

/// The directory part two paths share, in segments.
fn shared_dirs(a: &str, b: &str) -> usize {
    a.split('/')
        .zip(b.split('/'))
        .take_while(|(x, y)| x == y)
        .count()
}

/// Why extraction stopped before reading any source files.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExtractError {
    #[error(
        "색인 문서 {documents}개 가운데 workspace 패키지 폴더에 드는 것이 0개임 (예: {samples}). SCIP 색인이 이 workspace의 것이 맞는지, 경로 구분자를 확인할 것"
    )]
    NoWorkspaceDocuments { documents: usize, samples: String },
    #[error(
        "색인 문서가 0개임 (workspace 패키지 폴더에 드는 문서 0개). rust-analyzer scip 출력을 확인할 것"
    )]
    EmptyIndex,
}

/// Counts the SCIP documents (`N`) and how many fall in a workspace package folder (`M`).
/// Fails when `M == 0`, showing up to three unmatched document paths.
pub fn check_workspace_match(
    index: &Index,
    workspace: &Workspace,
) -> Result<(usize, usize), ExtractError> {
    let total = index.documents.len();
    if total == 0 {
        return Err(ExtractError::EmptyIndex);
    }
    let matched = index
        .documents
        .iter()
        .filter(|d| workspace.package_of(&d.path).is_some())
        .count();
    if matched == 0 {
        let samples = index
            .documents
            .iter()
            .take(3)
            .map(|d| d.path.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(ExtractError::NoWorkspaceDocuments {
            documents: total,
            samples,
        });
    }
    Ok((total, matched))
}

/// Like [`extract`], but stops before reading sources when no SCIP document falls in a
/// workspace package folder.
pub fn try_extract(input: &Input) -> Result<(Atlas, BuildReport), ExtractError> {
    try_extract_with_conditions(input, &conditions::BuildEnv::direct(input.config))
}

/// Like [`try_extract`], using observed build environment metadata for `#[cfg(...)]` evaluation
/// and D5 report provenance.
pub fn try_extract_with_conditions(
    input: &Input,
    env: &conditions::BuildEnv,
) -> Result<(Atlas, BuildReport), ExtractError> {
    try_extract_with_mir(input, env, &[])
}

/// Like [`try_extract_with_conditions`], additionally reading compiler-emitted stable MIR units
/// (`rustc --emit=mir`) to recover implicit drop and conversion call edges.
pub fn try_extract_with_mir(
    input: &Input,
    env: &conditions::BuildEnv,
    mir: &[implicit_drop::MirUnit],
) -> Result<(Atlas, BuildReport), ExtractError> {
    try_extract_with_compiler(input, env, mir, None)
}

/// Extract with span-MIR and workspace product LLVM IR.
pub fn try_extract_with_compiler(
    input: &Input,
    env: &conditions::BuildEnv,
    mir: &[implicit_drop::MirUnit],
    ir: Option<&mono_ir::Input>,
) -> Result<(Atlas, BuildReport), ExtractError> {
    check_workspace_match(input.index, input.workspace)?;
    Ok(extract_compiler(input, env, mir, ir))
}

/// What the SCIP documents' source files gave: their text (none for files the graph leaves out)
/// and which documents those are.
fn skip_graph_documents(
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
fn cfg_module_symbols<'a>(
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

fn normalize_rel_path(base: &str, rel: &str) -> String {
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

type BuildUnit = (usize, usize);
type ModuleLinks = Vec<Vec<(usize, cfg::CfgExpr)>>;

struct DocModules {
    cfgs: Vec<cfg::CfgExpr>,
    units: Vec<BTreeMap<BuildUnit, cfg::CfgExpr>>,
}

/// A file can be mounted both as an ordinary module and via a path attribute. Each
/// document has two nodes because the two mounts resolve child modules differently.
fn doc_cfgs(ix: &Index, ws: &Workspace, syntax: &[Option<syntax::Syntax>]) -> DocModules {
    let n = ix.documents.len();
    let by_path: HashMap<&str, usize> = ix
        .documents
        .iter()
        .enumerate()
        .map(|(di, d)| (d.path.as_str(), di))
        .collect();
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
            if let Some(&di) = by_path.get(target.src_path.as_str()) {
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
fn parse_sources(texts: &[Option<String>]) -> Vec<Option<syntax::Syntax>> {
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
fn test_module_dirs(ix: &Index, syntax: &[Option<syntax::Syntax>]) -> Vec<String> {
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
fn in_test_dir(test_dirs: &[String], path: &str) -> bool {
    test_dirs.iter().any(|t| {
        path.strip_prefix(t.as_str())
            .is_some_and(|rest| rest == ".rs" || rest.starts_with('/'))
    })
}

/// What the definitions pass found besides the functions themselves.
struct Collected<'a> {
    defs: Vec<Def>,
    /// non-test const, static and type symbols, which tests may reach instead of a function
    prod_non_fn_symbols: HashSet<&'a str>,
    /// standard traits derived on workspace types
    derived_types: HashMap<TypeKey, HashSet<String>>,
}

/// What one document gives [`collect_defs`].
#[derive(Default)]
struct DocDefs<'a> {
    defs: Vec<Def>,
    prod_non_fn_symbols: Vec<&'a str>,
    /// standard traits derived on a workspace type
    derived: Vec<(TypeKey, Vec<String>)>,
    unreadable: Vec<String>,
    trait_declarations: usize,
}

/// The SCIP function (including attribute-macro rewrites) and its narrowed source item.
fn indexed_function(
    def: &index::Def,
    kind: Kind,
    members: &HashSet<&str>,
    syn: Option<&syntax::Syntax>,
    lines: &[&str],
) -> Option<(Symbol, Range, Option<source::Item>)> {
    if !kind.is_function() && !syn.is_some_and(|s| s.is_fn_at(def.at)) {
        return None;
    }
    let sym = Symbol::parse(&def.symbol)?;
    if !members.contains(sym.package.as_str()) {
        return None;
    }
    let range = syn
        .and_then(|s| s.narrow(def.at, def.range))
        .unwrap_or(def.range);
    Some((sym, range, source::cut(lines, range)))
}

/// Collects the functions of the workspace packages with their role (graph, test or test-only),
/// plus the derives and non-function symbols the later steps look at.
#[allow(clippy::too_many_arguments)]
fn collect_defs<'a>(
    input: &Input<'a>,
    members: &HashSet<&str>,
    texts: &[Option<String>],
    syntax: &[Option<syntax::Syntax>],
    cfg_modules: &HashMap<&str, Vec<cfg::CfgExpr>>,
    modules: &DocModules,
    test_dirs: &[String],
    resolved: Option<&workspace::ResolvedFeatures>,
    target_cfg: Option<&cfg::TargetCfg>,
    report: &mut BuildReport,
) -> Collected<'a> {
    let ix = input.index;
    let ws = input.workspace;
    let dev_only = ws.dev_only_crates();
    let mut prod_non_fn_symbols: HashSet<&str> = HashSet::new();
    let mut derived_types: HashMap<TypeKey, HashSet<String>> = HashMap::new();
    let mut defs: Vec<Def> = Vec::new();
    // each document on its own, on several threads; put together in document order
    let per_doc = par::map(
        ix.documents.len(),
        |di| texts[di].as_ref().map_or(0, String::len),
        |di| {
            let d = &ix.documents[di];
            let mut out = DocDefs::default();
            let Some(text) = &texts[di] else {
                return out;
            };
            let lines: Vec<&str> = text.lines().collect();
            let integration = ws.in_package(&d.path).starts_with("tests/");
            let test_file = modules.units[di].is_empty() && in_test_dir(test_dirs, &d.path);
            let pkg_name = ws.package_of(&d.path).map(|p| p.name.as_str());
            let dev_only_pkg = pkg_name.is_some_and(|n| dev_only.contains(n));
            let syn = syntax[di].as_ref();
            let eval_prod = |pkg: &str, expr: &cfg::CfgExpr| -> bool {
                let prod_ctx = cfg::CfgContext {
                    test: false,
                    features: resolved.and_then(|r| r.product.get(pkg)),
                    target: target_cfg,
                };
                expr.eval(&prod_ctx) != cfg::Tri::False
                    || resolved.is_some_and(|r| {
                        if expr.eval(&cfg::CfgContext {
                            features: None,
                            ..prod_ctx
                        }) == cfg::Tri::False
                        {
                            return false;
                        }
                        r.per_program.iter().any(|prog| {
                            modules.units[di].iter().any(|(&unit, unit_cfg)| {
                                let features = prog.features.get(&ws.packages[unit.0].name);
                                let context = cfg::CfgContext {
                                    features,
                                    ..prod_ctx
                                };
                                prog.units.contains(&unit)
                                    && unit_cfg.eval(&context) != cfg::Tri::False
                                    && expr.eval(&context) != cfg::Tri::False
                            })
                        })
                    })
            };
            let combine_cfg = |symbol: &str, at: Pos, attrs: &str| -> cfg::CfgExpr {
                let mut parts = Vec::new();
                if !modules.cfgs[di].is_unconditional() {
                    parts.push(modules.cfgs[di].clone());
                }
                if let Some(s) = syn {
                    parts.extend(s.cfgs_at(at));
                }
                parts.extend(cfg::parse_attrs_str(attrs));
                parts.extend(
                    symbol
                        .match_indices('/')
                        .filter_map(|(end, _)| cfg_modules.get(&symbol[..=end]))
                        .flatten()
                        .cloned(),
                );
                cfg::CfgExpr::all(parts)
            };
            for def in &d.defs {
                let kind = ix.kind(&def.symbol);
                // record derived standard traits on workspace types (N5) and non-test const/static/type
                // symbols (N4) before filtering to functions
                if kind == Kind::Type
                    && let Some(sym) = Symbol::parse(&def.symbol)
                    && members.contains(sym.package.as_str())
                    && let Some((symbol::Desc::Type(ty_name), prefix)) =
                        sym.descriptors.split_last()
                    && let Some(it) = source::cut(&lines, def.range)
                {
                    let std_derives: Vec<String> = derived_traits(&it.code)
                        .into_iter()
                        .filter(|t| STD_DERIVE_TRAITS.contains(&t.as_str()))
                        .collect();
                    if !std_derives.is_empty() {
                        out.derived.push((
                            (
                                sym.package.clone(),
                                desc_prefix_key(prefix),
                                ty_name.clone(),
                            ),
                            std_derives,
                        ));
                    }
                }
                if !integration
                    && !test_file
                    && !dev_only_pkg
                    && let Some(sym) = Symbol::parse(&def.symbol)
                    && members.contains(sym.package.as_str())
                {
                    let is_const_or_type = matches!(
                        kind,
                        Kind::Type | Kind::Variant | Kind::Constant | Kind::Static
                    ) || (kind != Kind::Field
                        && !kind.is_function()
                        && def.symbol.ends_with('.')
                        && !def.symbol.ends_with(").")
                        && (ix
                            .symbols
                            .get(&def.symbol)
                            .and_then(|info| info.sig.as_deref())
                            .is_some_and(is_const_or_static_sig)
                            || lines
                                .get(def.at.line as usize)
                                .is_some_and(|l| is_const_or_static_sig(l))));
                    if is_const_or_type {
                        let attrs = source::cut(&lines, def.range)
                            .map(|it| it.attrs)
                            .unwrap_or_default();
                        let item_cfg = combine_cfg(&def.symbol, def.at, &attrs);
                        let pkg = pkg_name.unwrap_or(sym.package.as_str());
                        if eval_prod(pkg, &item_cfg) {
                            out.prod_non_fn_symbols.push(&def.symbol);
                        }
                    }
                }
                let Some((sym, range, item)) = indexed_function(def, kind, members, syn, &lines)
                else {
                    continue;
                };
                let Some(item) = item else {
                    out.unreadable
                        .push(format!("{}:{}", d.path, def.at.line + 1));
                    continue;
                };
                if !item.code.trim_end().ends_with('}') {
                    out.trait_declarations += 1;
                    continue;
                }
                let def_cfg = combine_cfg(&def.symbol, def.at, &item.attrs);
                let pkg = pkg_name.unwrap_or(sym.package.as_str());
                let prod_active = eval_prod(pkg, &def_cfg);
                let role = if is_test_attr(&item.attrs) {
                    Role::Test
                } else if integration || test_file || dev_only_pkg || !prod_active {
                    Role::TestOnly
                } else {
                    Role::Graph
                };
                out.defs.push(Def {
                    symbol: def.symbol.clone(),
                    sym,
                    doc: di,
                    at: def.at,
                    range,
                    item,
                    role,
                    integration,
                    cfg: def_cfg,
                });
            }
            // SCIP can index the test half of a cfg-switched function alone. Its matching
            // production declaration has the same symbol and a different source range.
            if let Some(syn) = syn
                && !integration
                && !test_file
                && !dev_only_pkg
            {
                let mut recovered = Vec::new();
                for variants in syn.cfg_functions.values() {
                    let mut indexed = out
                        .defs
                        .iter()
                        .filter(|d| variants.iter().any(|(at, _)| *at == d.at));
                    let Some(twin) = indexed.next().filter(|d| d.role == Role::TestOnly) else {
                        continue;
                    };
                    if indexed.next().is_some() {
                        continue;
                    }
                    let pkg = pkg_name.unwrap_or(&twin.sym.package);
                    let test_ctx =
                        site_cfg_context(ws.package_of(&d.path), resolved, target_cfg, true);
                    for &(at, range) in variants.iter().filter(|(at, _)| *at != twin.at) {
                        let def_cfg = combine_cfg(&twin.symbol, at, "");
                        if !eval_prod(pkg, &def_cfg) || def_cfg.eval(&test_ctx) != cfg::Tri::False {
                            continue;
                        }
                        if let Some(item) = source::cut(&lines, range) {
                            recovered.push(Def {
                                symbol: twin.symbol.clone(),
                                sym: twin.sym.clone(),
                                doc: di,
                                at,
                                range,
                                item,
                                role: Role::Graph,
                                integration,
                                cfg: def_cfg,
                            });
                        }
                    }
                }
                recovered.sort_by_key(|d| d.at);
                out.defs.extend(recovered);
            }
            // the derives were read with syn: let proc-macro2 drop its copies of the items
            proc_macro2::extra::invalidate_current_thread_spans();
            out
        },
    );
    for o in per_doc {
        defs.extend(o.defs);
        prod_non_fn_symbols.extend(o.prod_non_fn_symbols);
        for (k, v) in o.derived {
            derived_types.entry(k).or_default().extend(v);
        }
        report.unreadable.extend(o.unreadable);
        report.trait_declarations += o.trait_declarations;
    }
    Collected {
        defs,
        prod_non_fn_symbols,
        derived_types,
    }
}

/// Gives each function its id: the symbol's path; a path several files define in the graph gets the
/// file appended.
fn assign_ids(ix: &Index, defs: &[Def]) -> Vec<String> {
    let mut by_path: HashMap<String, usize> = HashMap::new();
    for d in defs.iter().filter(|d| d.role == Role::Graph) {
        *by_path.entry(d.sym.path()).or_default() += 1;
    }
    let mut ids: Vec<String> = defs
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
    // still the same in one file (a local `struct Visitor` in two functions, two impls rust-analyzer
    // writes with the same symbol): the second and later get `#2`, `#3` in the order they are written
    let mut seen: HashMap<String, usize> = HashMap::new();
    for (i, d) in defs.iter().enumerate() {
        if d.role != Role::Graph {
            continue;
        }
        let n = seen.entry(ids[i].clone()).or_default();
        *n += 1;
        if *n > 1 {
            ids[i] = format!("{}#{n}", ids[i]);
        }
    }
    ids
}

/// Definition indexes by symbol.
fn index_by_symbol<'a>(symbols: impl Iterator<Item = &'a str>) -> HashMap<&'a str, Vec<usize>> {
    let mut by_symbol: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, symbol) in symbols.enumerate() {
        by_symbol.entry(symbol).or_default().push(i);
    }
    by_symbol
}

type TraitImpls<'a> = HashMap<(&'a str, &'a str), Vec<usize>>;

fn trait_key<'a>(raw: &'a str, sym: &'a Symbol) -> Option<(&'a str, &'a str)> {
    Some((&raw[..=raw.rfind('#')?], sym.method()?))
}

type InheritedDefaults<'a> = HashMap<(&'a str, &'a str), Vec<(usize, cfg::CfgExpr)>>;

fn trait_impls<'a>(
    ctx: &Ctx<'a>,
    members: &HashSet<&str>,
    doc_cfgs: &[cfg::CfgExpr],
) -> (TraitImpls<'a>, InheritedDefaults<'a>) {
    let mut by_name = HashMap::<String, Option<&str>>::new();
    for (raw, info) in &ctx.ix.symbols {
        if info.kind == Kind::Trait
            && let Some(sym) = Symbol::parse(raw)
            && members.contains(sym.package.as_str())
            && let Some(symbol::Desc::Type(name)) = sym.descriptors.into_iter().last()
        {
            by_name
                .entry(name)
                .and_modify(|v| *v = None)
                .or_insert(Some(raw));
        }
    }
    let mut impls = TraitImpls::new();
    for (i, d) in ctx.defs.iter().enumerate() {
        let (Some((_, Some(written))), Some(method)) = (d.sym.impl_of(), d.sym.method()) else {
            continue;
        };
        if d.role != Role::Graph {
            continue;
        }
        let reference = implicit_drop::innermost_impl(ctx, d.doc, d.at)
            .and_then(|(_, im)| im.trait_.as_ref())
            .and_then(|(_, at)| ctx.symbol_at(d.doc, *at));
        let canonical = reference.or_else(|| by_name.get(trait_name(written)).copied().flatten());
        if let Some(tr) = canonical
            && ctx.ix.kind(tr) == Kind::Trait
        {
            impls.entry((tr, method)).or_default().push(i);
        }
    }
    let mut defaults = HashMap::<_, HashSet<_>>::new();
    for d in ctx.defs {
        if ctx.ix.is_trait_method(&d.symbol)
            && let Some((tr, method)) = trait_key(&d.symbol, &d.sym)
        {
            defaults.entry(tr).or_default().insert(method);
        }
    }
    let mut inherited = InheritedDefaults::new();
    for (doc, syntax) in ctx.syntax.iter().enumerate() {
        let Some(syn) = syntax else { continue };
        for im in &syn.trait_impls {
            let canonical = ctx.symbol_at(doc, im.trait_at).or_else(|| {
                let (_, im) = implicit_drop::innermost_impl(ctx, doc, im.trait_at)?;
                by_name.get(&im.trait_.as_ref()?.0).copied().flatten()
            });
            let Some((tr, methods)) = canonical.and_then(|tr| defaults.get_key_value(tr)) else {
                continue;
            };
            let block_cfg = syn.cfgs_at(im.trait_at);
            for &method in methods {
                let overrides = im
                    .methods
                    .iter()
                    .filter(|(_, name, _)| name.trim_start_matches("r#") == method)
                    .map(|(at, _, _)| {
                        cfg::CfgExpr::all(
                            syn.cfgs_at(*at)
                                .into_iter()
                                .filter(|c| !block_cfg.contains(c)),
                        )
                    });
                let overridden = cfg::CfgExpr::any(overrides);
                if overridden.is_unconditional() {
                    continue;
                }
                let active = cfg::CfgExpr::all(block_cfg.iter().cloned().chain([
                    doc_cfgs[doc].clone(),
                    cfg::CfgExpr::Not(Box::new(overridden)),
                ]));
                inherited
                    .entry((tr, method))
                    .or_default()
                    .push((doc, active));
            }
        }
    }
    (impls, inherited)
}

fn workspace_trait_method(ix: &Index, raw: &str, members: &HashSet<&str>) -> Option<Symbol> {
    if !ix.is_trait_method(raw) {
        return None;
    }
    Symbol::parse(raw).filter(|sym| members.contains(sym.package.as_str()))
}

/// Collects workspace trait method calls for narrowing, edge emission and specialization.
fn collect_dyn_sites(
    input: &SiteInputs,
    impls: &TraitImpls<'_>,
    inherited: &InheritedDefaults<'_>,
) -> (Vec<generic::DynSite>, HashSet<(usize, Pos)>) {
    let SiteInputs {
        ctx,
        skip_doc,
        members,
        resolved,
        target_cfg,
        ..
    } = *input;
    let ix = ctx.ix;
    let linkable = ctx.ws.linkable();
    let mut dyn_sites = Vec::new();
    let mut inherited_sites = HashSet::new();
    for (di, d) in ix.documents.iter().enumerate() {
        if skip_doc[di] {
            continue;
        }
        for r in &d.refs {
            if let Some(sym) = workspace_trait_method(ix, &r.symbol, members)
                && let (Some(tr), Some(key)) = (sym.owner_type(), trait_key(&r.symbol, &sym))
                && let Some(list) = impls.get(&key)
                && let Some(from) = ctx.enclosing(di, r.at)
            {
                let caller = &ctx.defs[from];
                let programs = resolved.filter(|_| caller.role == Role::Graph).map(|res| {
                    let call_cfg = cfg::CfgExpr::all(
                        ctx.syntax[di]
                            .iter()
                            .flat_map(|s| s.cfgs_at(r.at))
                            .chain([caller.cfg.clone()]),
                    );
                    res.per_program
                        .iter()
                        .filter(|prog| ctx.active_in_program(di, &call_cfg, prog, target_cfg))
                        .collect::<Vec<_>>()
                });
                let active = |doc, cfg: &cfg::CfgExpr| {
                    programs.as_ref().map(|programs| {
                        programs
                            .iter()
                            .any(|prog| ctx.active_in_program(doc, cfg, prog, target_cfg))
                    })
                };
                let linked = |pkg: &str| {
                    linkable.as_ref().is_none_or(|l| {
                        l.get(caller.sym.package.as_str())
                            .is_some_and(|v| v.contains(pkg))
                    })
                };
                let candidates: Vec<_> = list
                    .iter()
                    .copied()
                    .filter(|&i| {
                        let d = &ctx.defs[i];
                        active(d.doc, &d.cfg).unwrap_or_else(|| linked(&d.sym.package))
                    })
                    .collect();
                if !candidates.is_empty() {
                    if inherited.get(&key).is_some_and(|blocks| {
                        blocks.iter().any(|(doc, cfg)| {
                            active(*doc, cfg).unwrap_or_else(|| {
                                let path = &ix.documents[*doc].path;
                                let pkg = ctx.ws.package_of(path);
                                let test = caller.role != Role::Graph;
                                pkg.is_some_and(|p| linked(&p.name))
                                    && (test || !ctx.ws.in_package(path).starts_with("tests/"))
                                    && cfg.eval(&site_cfg_context(pkg, resolved, target_cfg, test))
                                        != cfg::Tri::False
                            })
                        })
                    }) {
                        inherited_sites.insert((di, r.at));
                    }
                    dyn_sites.push(generic::DynSite {
                        doc: di,
                        at: r.at,
                        trait_: tr.to_string(),
                        trait_sym: key.0.to_string(),
                        impls: candidates,
                    });
                }
            }
        }
    }
    (dyn_sites, inherited_sites)
}

struct SiteImpls {
    overrides: Vec<usize>,
    default_body: bool,
}

type ImplsBySite = HashMap<(usize, Pos), SiteImpls>;

/// Solves generic type narrowing and returns `(dyn_sites, solver, narrowed_by_site)`.
fn narrowed_impls<'c, 'a>(
    input: &SiteInputs<'c, 'a>,
    impls: &TraitImpls<'_>,
    inherited: &InheritedDefaults<'_>,
) -> (
    Vec<generic::DynSite>,
    generic::Solver<'c, 'a>,
    ImplsBySite,
    PhaseTiming,
) {
    let (mut dyn_sites, inherited_sites) = collect_dyn_sites(input, impls, inherited);
    let start = Instant::now();
    let (solver, per_site) = generic::Solver::solve(input, &mut dyn_sites);
    let narrowed: ImplsBySite = dyn_sites
        .iter()
        .zip(per_site)
        .map(|(s, allowed)| {
            let key = (s.doc, s.at);
            let explicit = input
                .ctx
                .call_at(s.doc, s.at)
                .and_then(|c| c.qual.as_deref())
                .is_some_and(|q| {
                    q.name == s.trait_ || input.ctx.symbol_at(s.doc, q.at) == Some(&s.trait_sym)
                });
            let default_body = explicit
                || (inherited_sites.contains(&key)
                    && (allowed.is_none()
                        || solver
                            .select_for_site(s, &HashMap::new())
                            .is_none_or(|(_, needs_default)| needs_default)));
            let mut overrides = s.impls.clone();
            if let Some(allowed) = allowed {
                overrides.retain(|i| allowed.contains(i));
            }
            (
                key,
                SiteImpls {
                    overrides,
                    default_body,
                },
            )
        })
        .collect();
    let timing = PhaseTiming::new("generic.solve", start, &[("dynamicSites", dyn_sites.len())]);
    (dyn_sites, solver, narrowed, timing)
}

/// Common lookup and visibility inputs for all call-site passes.
struct SiteInputs<'s, 'a> {
    ctx: &'s Ctx<'a>,
    skip_doc: &'s [bool],
    members: &'s HashSet<&'s str>,
    resolved: Option<&'s workspace::ResolvedFeatures>,
    target_cfg: Option<&'s cfg::TargetCfg>,
    commands: &'s [config::CommandConfig],
}

struct CollectedSites {
    outgoing: Vec<Vec<Site>>,
    reference_counts: Vec<u64>,
    processes: process::ProcessResult,
    drop_stats: implicit_drop::AnalysisStats,
    mir_timings: Vec<PhaseTiming>,
    generated: implicit_drop::generated::Evidence,
}

fn site_cfg_context<'a>(
    package: Option<&workspace::Package>,
    resolved: Option<&'a workspace::ResolvedFeatures>,
    target: Option<&'a cfg::TargetCfg>,
    test: bool,
) -> cfg::CfgContext<'a> {
    let features = package.zip(resolved).and_then(|(p, r)| {
        let features = if test { &r.dev } else { &r.product };
        features.get(&p.name)
    });
    cfg::CfgContext {
        test,
        features,
        target,
    }
}

/// Turns each reference inside a function into a call site of the innermost function around it:
/// `call` or `spawn` edges to the function referred to, and `dyn` edges to the implementations
/// when it is a workspace trait method. Returns the sites per function and how many call sites
/// each function has from graph functions.
fn reference_sites(
    input: &SiteInputs,
    narrowed: &ImplsBySite,
    found: &adapters::Found,
    exec: &callable::ExecEvidence,
) -> (Vec<Vec<Site>>, Vec<u64>) {
    let SiteInputs {
        ctx,
        skip_doc,
        resolved,
        target_cfg,
        ..
    } = *input;
    let defs = ctx.defs;
    let ix = ctx.ix;
    let mut out: Vec<Vec<Site>> = vec![Vec::new(); defs.len()];
    let mut sites: Vec<u64> = vec![0; defs.len()];
    // each document on its own, on several threads; put together in document order
    let per_doc = par::map(
        ix.documents.len(),
        |di| ix.documents[di].refs.len(),
        |di| {
            let d = &ix.documents[di];
            // the sites by the function they are in, and the functions a graph function calls
            let mut got: Vec<(usize, Site)> = Vec::new();
            let mut counted: Vec<usize> = Vec::new();
            if skip_doc[di] {
                return (got, counted);
            }
            let package = ctx.ws.package_of(&d.path);
            let product_cfg = site_cfg_context(package, resolved, target_cfg, false);
            let test_cfg = site_cfg_context(package, resolved, target_cfg, true);
            for r in &d.refs {
                let direct = ctx.resolve(&r.symbol, di, r.at);
                let implementations = narrowed.get(&(di, r.at));
                if direct.is_none() && implementations.is_none() {
                    continue;
                }
                let Some(from) = ctx.enclosing(di, r.at) else {
                    continue;
                };
                let cfg_context = if defs[from].role == Role::Graph {
                    &product_cfg
                } else {
                    &test_cfg
                };
                if let Some(syn) = &ctx.syntax[di]
                    && ((!syn.cfg_active_at(r.at, cfg_context) && implementations.is_none())
                        // the argument names a local closure, whose body is what runs
                        || syn.local_closure_bind(r.at).is_some())
                {
                    continue;
                }
                if ctx.in_local_const_init(di, r.at, from) {
                    continue;
                }
                if found.skip.contains(&(di, r.at)) {
                    continue;
                }
                if !exec.is_executed(di, r.at) {
                    continue;
                }
                let cond = std::cell::LazyCell::new(|| ctx.cond_at(di, r.at, from));
                // where the reference is, and how many loops of its function are around it
                let call_site = || {
                    let body = defs[from].range;
                    let loops = ctx.syntax[di].iter().flat_map(|s| &s.loops);
                    let depth = loops
                        .filter(|l| body.contains(l.start) && l.contains(r.at))
                        .count() as u32;
                    Some(CallSite {
                        line: r.at.line + 1,
                        col: Some(r.at.col + 1),
                        loop_depth: (depth > 0).then_some(depth),
                    })
                };
                if let Some(to) = direct.filter(|_| {
                    implementations.is_none_or(|s| s.overrides.is_empty() || s.default_body)
                }) {
                    let allow_target = to != from || exec.has_syntax(di);
                    if allow_target && defs[to].role != Role::Test {
                        let inferred_via = exec.inferred_via(di, r.at);
                        let inferred = inferred_via.is_some();
                        let spawned = !inferred
                            && (exec.is_spawned(di, r.at)
                                || found.spawn[di].iter().any(|s| s.contains(r.at)));
                        let kind = if spawned {
                            EdgeKind::Spawn
                        } else {
                            EdgeKind::Call
                        };
                        got.push((
                            from,
                            Site {
                                to,
                                kind,
                                cond: (*cond).clone(),
                                via: inferred_via.map(str::to_string),
                                inferred,
                                site: call_site(),
                            },
                        ));
                        if !inferred
                            && to != from
                            && defs[from].role == Role::Graph
                            && kind == EdgeKind::Call
                        {
                            counted.push(to);
                        }
                    }
                    if !ix.is_trait_method(&r.symbol) {
                        continue;
                    }
                }
                if let Some(list) = implementations {
                    // Inside a trait's default method `m1`, `self.m2()` on the same trait cannot run
                    // for a type that overrides `m1` directly.
                    let self_default_m1 = if ix.is_trait_method(&defs[from].symbol)
                        && defs[from]
                            .symbol
                            .rfind('#')
                            .map(|i| &defs[from].symbol[..=i])
                            == r.symbol.rfind('#').map(|i| &r.symbol[..=i])
                        && is_self_call(ctx, di, r.at)
                    {
                        defs[from]
                            .symbol
                            .rfind('#')
                            .map(|i| &defs[from].symbol[i + 1..])
                    } else {
                        None
                    };
                    for &to in &list.overrides {
                        if let Some(m1) = self_default_m1
                            && let Some(i) = defs[to].symbol.rfind(']')
                        {
                            let mut over = String::with_capacity(i + 1 + m1.len());
                            over.push_str(&defs[to].symbol[..=i]);
                            over.push_str(m1);
                            if ctx.by_symbol.contains_key(over.as_str()) {
                                continue;
                            }
                        }
                        if to != from {
                            got.push((
                                from,
                                Site {
                                    to,
                                    kind: EdgeKind::Dyn,
                                    cond: (*cond).clone(),
                                    via: None,
                                    inferred: true,
                                    site: call_site(),
                                },
                            ));
                        }
                    }
                }
            }
            (got, counted)
        },
    );
    for (got, counted) in per_doc {
        for (from, site) in got {
            out[from].push(site);
        }
        for to in counted {
            sites[to] += 1;
        }
    }
    (out, sites)
}

/// Compiler-observed sites and additional source sites, grouped for assembly after references.
fn extra_sites(
    input: &SiteInputs,
    found: &adapters::Found,
    mir: &[implicit_drop::MirUnit],
    exec: &callable::ExecEvidence,
    has_mono: bool,
) -> implicit_drop::MirEdges {
    let SiteInputs {
        ctx,
        skip_doc,
        members,
        ..
    } = *input;
    let defs = ctx.defs;
    let (mut analysis, mut out) = par::both(
        || implicit_drop::analyze_edges(ctx, defs, members, skip_doc, mir, exec),
        || {
            let mut out = Vec::new();
            out.extend(callback::edges(
                ctx,
                defs,
                members,
                skip_doc,
                &found.skip,
                has_mono,
            ));
            out.extend(const_init::edges(ctx, defs, members, skip_doc, &found.skip));
            out
        },
    );
    let existing: HashSet<_> = out
        .iter()
        .map(|(from, site)| (*from, site.to, site.kind))
        .collect();
    out.extend(analysis.sites.into_iter().filter(|(from, site)| {
        site.via.as_deref() == Some("implicit Drop")
            || !existing.contains(&(*from, site.to, site.kind))
    }));
    analysis.sites = out;
    analysis
}

/// Reference and implicit sites can be found independently. Process analysis reads their
/// combined result (including adapter registrations); logger analysis also reads process sites.
/// Preserve insertion order because it determines which site's evidence represents each pair.
fn collect_sites(
    input: &SiteInputs,
    narrowed: &ImplsBySite,
    found: &mut adapters::Found,
    exec: &callable::ExecEvidence,
    mir: &[implicit_drop::MirUnit],
    mono: Option<(mono_ir::Scan, bool)>,
) -> CollectedSites {
    let (
        implicit_drop::MirEdges {
            sites: mut extra,
            drop_stats,
            mut direct_sites,
            generated,
            timings: mir_timings,
        },
        (mut outgoing, reference_counts),
    ) = par::both(
        || extra_sites(input, found, mir, exec, mono.is_some()),
        || reference_sites(input, narrowed, found, exec),
    );
    let ctx = input.ctx;
    if let Some((scan, true)) = &mono {
        let live = |(from, site): &(usize, Site)| {
            site.kind != EdgeKind::Dyn
                || !ctx.is_graph(*from)
                || scan.may_have_target(&ctx.ids[site.to])
        };
        extra.retain(live);
        direct_sites.retain(live);
    }
    let tables = fnptr::take_sites(&mut extra);
    let (extra, mut registered) = implicit_drop::registered::separate(extra);
    for (from, site) in extra.into_iter().chain(found.extra.drain(..)) {
        outgoing[from].push(site);
    }
    let SiteInputs {
        ctx,
        skip_doc,
        members,
        resolved,
        target_cfg,
        ..
    } = *input;
    let mut processes =
        process::boundaries(input, &outgoing, &found.cli_subcommands, input.commands);
    for (from, site) in processes
        .test_edges
        .drain(..)
        .chain(processes.product_edges.drain(..))
    {
        outgoing[from].push(site);
    }
    for (from, site) in callback::logger_edges(
        ctx,
        members,
        skip_doc,
        &found.skip,
        &outgoing,
        resolved,
        target_cfg,
    ) {
        outgoing[from].push(site);
    }
    fnptr::append_sites(&mut outgoing, tables);
    if let Some((scan, _)) = &mono {
        registered.retain(|(from, site)| !scan.contains_pair(&ctx.ids[*from], &ctx.ids[site.to]));
    }
    implicit_drop::registered::append(registered, &mut outgoing);
    add_mir_sites(&mut outgoing, direct_sites);
    if let Some((scan, _)) = mono {
        add_mono_sites(ctx, &mut outgoing, scan, exec, members);
    }
    CollectedSites {
        outgoing,
        reference_counts,
        processes,
        drop_stats,
        mir_timings,
        generated,
    }
}

fn add_mir_sites(outgoing: &mut [Vec<Site>], direct_sites: Vec<(usize, Site)>) {
    let mut prior_from = None;
    let mut existing = HashSet::new();
    for (from, site) in direct_sites {
        if prior_from != Some(from) {
            existing.clear();
            existing.extend(outgoing[from].iter().map(|prior| prior.to));
            prior_from = Some(from);
        }
        if !existing.contains(&site.to) {
            outgoing[from].push(site);
        }
    }
}

/// Atlas includes outer attributes in the source range. LLVM records the fn token.
pub fn rust_debug_index<'a>(
    functions: impl IntoIterator<Item = (&'a str, u32, &'a str, &'a str)>,
) -> mono_ir::DebugIndex {
    mono_ir::DebugIndex::new(functions.into_iter().map(|(file, line, id, code)| {
        let offset = if code.trim_start().starts_with('#')
            && let Ok(item) = syn::parse_str::<syn::ImplItemFn>(code)
            && item.sig.ident.to_string().trim_start_matches("r#")
                == id
                    .rsplit("::")
                    .next()
                    .unwrap_or(id)
                    .trim_start_matches("r#")
        {
            item.sig.fn_token.span.start().line.saturating_sub(1) as u32
        } else {
            0
        };
        (file, line, id, code, offset)
    }))
}

fn track_impl_headers(index: &mut mono_ir::DebugIndex, ctx: &Ctx, by_def: &HashMap<usize, usize>) {
    for (doc, syntax) in ctx.syntax.iter().enumerate() {
        let file = &ctx.ix.documents[doc].path;
        for im in syntax.iter().flat_map(|s| &s.trait_impls) {
            for (at, name, _) in &im.methods {
                if let Some(&id) = ctx.def_at(doc, *at).and_then(|i| by_def.get(&i)) {
                    for line in im.range.start.line..=im.trait_at.line {
                        index.register_impl_header(file, line + 1, name, id);
                    }
                }
            }
        }
    }
}

fn mono_sites(
    ctx: &Ctx,
    ir: &mono_ir::Input,
    narrowed: &mut ImplsBySite,
    timings: &mut Vec<PhaseTiming>,
) -> Option<(mono_ir::Scan, bool)> {
    let graph: Vec<_> = (0..ctx.defs.len()).filter(|&i| ctx.is_graph(i)).collect();
    let mut index = rust_debug_index(graph.iter().map(|&i| {
        let def = &ctx.defs[i];
        (
            ctx.ix.documents[def.doc].path.as_str(),
            def.item.line,
            ctx.ids[i].as_str(),
            def.item.code.as_str(),
        )
    }));
    let by_def: HashMap<_, _> = graph.iter().enumerate().map(|(n, &i)| (i, n)).collect();
    track_impl_headers(&mut index, ctx, &by_def);
    let caller = |doc, at| by_def.get(&ctx.enclosing(doc, at)?).copied();
    if ir.complete {
        index.track_trait_lines(
            narrowed
                .keys()
                .filter_map(|&(doc, at)| caller(doc, at).map(|from| (from, at.line + 1))),
        );
    }
    let scan = match mono_ir::scan_ir_files(&ir.workspace, &ir.files, &index) {
        Ok(scan) => scan,
        Err(err) => {
            eprintln!("LLVM IR: {err}");
            return None;
        }
    };
    let complete = ir.complete && scan.mapped_units() == ir.files.len();
    if complete {
        for (&(doc, at), site) in narrowed {
            let targets = &mut site.overrides;
            let Some(from) = caller(doc, at) else {
                continue;
            };
            let calls = scan
                .trait_calls((from, at.line + 1))
                .filter(|(dynamic, calls)| {
                    !dynamic
                        && targets
                            .iter()
                            .any(|to| by_def.get(to).is_some_and(|i| calls.contains(i)))
                });
            targets.retain(|to| {
                let id = &ctx.ids[*to];
                scan.unresolved_targets.contains(id)
                    || match calls {
                        Some((_, calls)) => by_def.get(to).is_some_and(|i| calls.contains(i)),
                        None => scan.vtable_targets.contains(id) || scan.mono_targets.contains(id),
                    }
            });
        }
    }
    timings.extend([
        PhaseTiming {
            phase: "mono_ir.parse",
            wall_ms: scan.parse_ms,
            work: BTreeMap::from([
                ("targetsCollected", ir.files.len()),
                ("targetsExpected", ir.expected_targets),
                ("workspaceUnits", scan.mapped_units()),
            ]),
        },
        PhaseTiming {
            phase: "mono_ir.contract",
            wall_ms: scan.contract_ms,
            work: BTreeMap::from([("pairs", scan.pairs.len())]),
        },
    ]);
    Some((scan, complete))
}

fn add_mono_sites(
    ctx: &Ctx,
    outgoing: &mut [Vec<Site>],
    scan: mono_ir::Scan,
    exec: &callable::ExecEvidence,
    members: &HashSet<&str>,
) {
    let confirmed = |outgoing: &[Vec<Site>], from: usize, to: usize| {
        outgoing[from]
            .iter()
            .any(|site| matches!(site.kind, EdgeKind::Call | EdgeKind::Spawn) && site.to == to)
    };
    // A named function passed to a higher-order function already has an edge from its caller.
    let attributed: HashSet<_> = exec
        .hof_fn_args()
        .iter()
        .filter(|&&(caller, _, target)| confirmed(outgoing, caller, target))
        .map(|&(_, hof, target)| (hof, target))
        .collect();
    let by_id: HashMap<_, _> = ctx
        .ids
        .iter()
        .enumerate()
        .filter(|(i, _)| ctx.is_graph(*i))
        .map(|(i, id)| (id.as_str(), i))
        .collect();
    for pair in scan.pairs {
        let (from, to) = (by_id[pair.from.as_str()], by_id[pair.to.as_str()]);
        if !attributed.contains(&(from, to)) && !confirmed(outgoing, from, to) {
            outgoing[from].push(Site {
                to,
                kind: EdgeKind::Call,
                cond: None,
                via: Some("mono".into()),
                inferred: true,
                site: None,
            });
        }
    }
    let registered = scan.registrations.into_iter().filter_map(|(from, to)| {
        let (from, to) = (by_id[from.as_str()], by_id[to.as_str()]);
        let trait_path = ctx.impl_lib_trait(to, members)?;
        let def = &ctx.defs[to];
        ctx.syntax[def.doc].as_ref()?.fn_sig_at(def.at)?;
        let site = Site {
            to,
            kind: EdgeKind::Dyn,
            cond: None,
            via: Some(format!("vtable as {trait_path}")),
            inferred: true,
            site: None,
        };
        Some((from, site))
    });
    implicit_drop::registered::append(registered.collect(), outgoing);
}

/// The number of call sites at which a function counts as a hub.
fn hub_threshold(graph: &[usize], sites: &[u64]) -> u64 {
    let mut called: Vec<u64> = graph.iter().map(|&i| sites[i]).filter(|&n| n > 0).collect();
    called.sort_unstable_by(|a, b| b.cmp(a));
    let top = (((called.len() as f64) * HUB_SHARE) as usize).max(1);
    called
        .get(top - 1)
        .or(called.last())
        .copied()
        .unwrap_or(0)
        .max(HUB_MIN)
}

// names: `Type::method` or `function`; when several functions show the same name, the trait
// goes after a trait method and the module in front of anything else (`build::execute`)
fn display_names(defs: &[Def], graph: &[usize]) -> Vec<String> {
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
    names
}

/// Builds the function records of the graph functions: summary, doc, hub mark and body hash.
#[allow(clippy::too_many_arguments)]
fn build_functions(
    ctx: &Ctx,
    graph: &[usize],
    names: &[String],
    sites: &[u64],
    threshold: u64,
    members: &HashSet<&str>,
    report: &mut BuildReport,
    serde_callbacks: &HashMap<usize, bool>,
) -> Vec<Function> {
    let (ix, defs, ids) = (ctx.ix, ctx.defs, ctx.ids);
    let mut functions = Vec::with_capacity(graph.len());
    for (k, &i) in graph.iter().enumerate() {
        let d = &defs[i];
        // the doc comment rust-analyzer gives (`///`, `/** */`, `#[doc]`), else the body's `//!`
        let inner = source::inner_doc(&d.item.code);
        let comment = ix
            .symbols
            .get(&d.symbol)
            .and_then(|s| s.doc.as_deref())
            .or(inner.as_deref());
        let summary = comment.and_then(atlas_common::source::first_sentence);
        let doc = comment.and_then(atlas_common::source::first_paragraph);
        if summary.is_none() {
            report.summary_missing += 1;
        }
        let hub = (sites[i] >= threshold).then_some(Hub { callers: sites[i] });
        if hub.is_some() {
            report.hubs.push(ids[i].clone());
        }
        functions.push(Function {
            id: ids[i].clone(),
            symbol: Some(d.symbol.to_string()),
            krate: d.sym.package.clone(),
            name: names[k].clone(),
            file: ix.documents[d.doc].path.clone(),
            line: d.item.line,
            summary,
            keywords: None,
            doc,
            hash: atlas_model::hash::body_hash(&d.item.code),
            code: d.item.code.clone(),
            hub,
            note: None,
            lib_trait: ctx.impl_lib_trait(i, members).or_else(|| {
                serde_callbacks.get(&i).map(|&serialize| {
                    if serialize {
                        "serde::Serialize"
                    } else {
                        "serde::Deserialize"
                    }
                    .into()
                })
            }),
            end_line: Some(d.range.end.line + 1),
            unresolved_calls: None,
            indirect_calls: None,
            meta: None,
            partial: None,
            sem_hash: None,
            sem_lines: None,
            dep_hash: None,
            signature: None,
            metrics: None,
        });
    }
    functions
}

/// Folds the call sites into one edge per (from, to, kind) between graph functions. Returns the edges and
/// how many edges come into each definition.
fn build_edges(
    defs: &[Def],
    ids: &[String],
    graph: &[usize],
    out: &[Vec<Site>],
    report: &mut BuildReport,
) -> (Vec<Edge>, Vec<usize>) {
    let mut edges = Vec::new();
    let mut incoming = vec![0usize; defs.len()];
    for &i in graph {
        // per edge: its evidence, the guards its sites share, and the loop depth at each place
        let mut groups: IndexMap<(usize, EdgeKind), (&Site, SiteCond, Places)> = IndexMap::new();
        for site in &out[i] {
            if defs[site.to].role != Role::Graph {
                continue;
            }
            let (_, _, places) = groups
                .entry((site.to, site.kind))
                .and_modify(|(evidence, common, _)| {
                    common.retain(|guard| site.cond.iter().flatten().any(|g| guard == g));
                    if evidence.inferred && !site.inferred {
                        *evidence = site;
                    }
                })
                .or_insert_with(|| (site, site.cond.clone().unwrap_or_default(), Places::new()));
            if let Some(at) = &site.site {
                let depth = places.entry((at.line, at.col)).or_default();
                *depth = (*depth).max(at.loop_depth);
            }
        }
        for ((to, _), (s, common, places)) in groups {
            let sites = places
                .into_iter()
                .map(|((line, col), loop_depth)| CallSite {
                    line,
                    col,
                    loop_depth,
                });
            let sites: Vec<CallSite> = sites.collect();
            let conf = s.inferred.then_some(Confidence::Inferred);
            report.inferred_edges += usize::from(s.inferred);
            *report.edges.entry(s.kind.as_str().to_string()).or_default() += 1;
            incoming[to] += 1;
            edges.push(Edge {
                from: ids[i].clone(),
                to: ids[to].clone(),
                kind: s.kind,
                cond: (!common.is_empty()).then(|| {
                    syntax::clip(
                        common
                            .iter()
                            .map(|g| g.label.as_str())
                            .collect::<Vec<_>>()
                            .join(" && "),
                    )
                }),
                via: s.via.clone(),
                conf,
                ctx: None,
                sites: (!sites.is_empty()).then_some(sites),
                candidates: None,
            });
        }
    }
    (edges, incoming)
}

/// Builds the test records: what each test reaches through test-only helpers is its entry,
/// alongside compact non-graph dependency fingerprints (`const`/`static`, serde types, helpers)
/// and target-scoped stable test IDs.
#[allow(clippy::too_many_arguments)]
fn build_tests(
    ctx: &Ctx,
    out: &[Vec<Site>],
    processes: &process::ProcessResult,
    prod_non_fn_symbols: &HashSet<&str>,
    members: &HashSet<&str>,
    skip_doc: &[bool],
    test_entry_ctxs: &HashMap<(usize, usize), Vec<String>>,
    process_gaps: &HashSet<usize>,
    report: &mut BuildReport,
) -> Vec<Test> {
    let (ix, defs, ids) = (ctx.ix, ctx.defs, ctx.ids);
    let dep_index = test_deps::TestDepIndex::build(ctx, defs, members, skip_doc);
    let mut test_ids = Vec::new();
    let mut seen_test_ids: HashMap<String, usize> = HashMap::new();
    for (i, d) in defs.iter().enumerate() {
        if d.role != Role::Test {
            continue;
        }
        let mut id = test_deps::test_id(ctx, d);
        let n = seen_test_ids.entry(id.clone()).or_default();
        *n += 1;
        if *n > 1 {
            id = format!("{id}#{n}");
        }
        test_ids.push((i, id));
    }
    let compute = |index: usize| {
        let i = test_ids[index].0;
        let d = &defs[i];
        // what the test reaches through test-only helpers
        let mut entry_ctx = Vec::new();
        let (mut entry, mut entry_defs, mut helper_defs, mut seen, mut stack) = (
            Vec::new(),
            Vec::new(),
            Vec::new(),
            HashSet::from([i]),
            vec![i],
        );
        while let Some(f) = stack.pop() {
            for to in out[f].iter().flat_map(|site| processes.entries(i, site)) {
                if !seen.insert(to) {
                    continue;
                }
                match defs[to].role {
                    Role::Graph => {
                        entry.push(ids[to].clone());
                        entry_defs.push(to);
                        if let Some(ctxs) = test_entry_ctxs.get(&(i, to))
                            && !ctxs.is_empty()
                        {
                            entry_ctx.push(TestEntryCtx {
                                entry: ids[to].clone(),
                                ctx: ctxs.clone(),
                            });
                        }
                    }
                    Role::TestOnly => {
                        helper_defs.push(to);
                        stack.push(to);
                    }
                    Role::Test => {}
                }
            }
        }
        let without_entry = entry.is_empty();
        let const_only = without_entry
            && seen.iter().any(|&f| {
                let doc = defs[f].doc;
                let range = defs[f].range;
                let refs = &ix.documents[doc].refs;
                let start = refs.partition_point(|r| r.at < range.start);
                refs[start..]
                    .iter()
                    .take_while(|r| range.contains(r.at))
                    .any(|r| prod_non_fn_symbols.contains(&*r.symbol))
            });
        let deps = dep_index.deps_for_test(ctx, defs, &helper_defs, &seen, &entry_defs);
        let mut unresolved = Vec::new();
        if process_gaps.contains(&i) {
            unresolved.push("unresolved child-process target".into());
        }
        let input_files = test_deps::test_input_files(
            ctx,
            std::iter::once(i).chain(helper_defs),
            &mut unresolved,
        );
        unresolved.sort_unstable();
        unresolved.dedup();
        let test = Test {
            id: None,
            name: d.sym.crate_path(),
            krate: Some(d.sym.package.clone()),
            kind: Some(if d.integration { "통합" } else { "단위" }.into()),
            framework: None,
            entry: Some(entry),
            deps: Some(deps),
            entry_ctx: (!entry_ctx.is_empty()).then_some(entry_ctx),
            input_files: Some(input_files),
            unresolved: (!unresolved.is_empty()).then_some(unresolved),
            since: None,
        };
        (test, without_entry, const_only)
    };
    let rows = par::map(test_ids.len(), |k| out[test_ids[k].0].len(), compute);
    #[cfg(test)]
    let mut serial_report = report.clone();
    let tests: Vec<_> = rows
        .into_iter()
        .zip(test_ids)
        .map(|((mut test, without_entry, const_only), (_, id))| {
            test.id = Some(id);
            report.tests_without_entry += usize::from(without_entry);
            report.tests_const_only += usize::from(const_only);
            test
        })
        .collect();
    #[cfg(test)]
    {
        let expected = build_tests_serial(
            ctx,
            out,
            processes,
            prod_non_fn_symbols,
            members,
            skip_doc,
            test_entry_ctxs,
            process_gaps,
            &mut serial_report,
        );
        assert_eq!(tests, expected);
        assert_eq!(
            (report.tests_without_entry, report.tests_const_only),
            (
                serial_report.tests_without_entry,
                serial_report.tests_const_only
            )
        );
    }
    tests
}

#[cfg(test)]
include!("../tests/parity/serial_tests.rs");

/// Joins the commands the adapters found, the binaries' `main` functions and the configured ones,
/// dropping repeated ids.
fn build_commands(
    ctx: &Ctx,
    found_commands: Vec<Command>,
    functions: &[Function],
    test_dirs: &[String],
    doc_test_only: &[bool],
    config: &config::Config,
    report: &mut BuildReport,
) -> Vec<Command> {
    let mut commands = found_commands;
    commands.extend(bin_commands(ctx, functions, test_dirs, doc_test_only));
    let fn_ids: HashSet<&str> = functions.iter().map(|f| f.id.as_str()).collect();
    for c in config.commands() {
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
    commands
}

/// Lists public async functions nothing calls and no command starts from: likely handlers an
/// adapter missed.
fn mark_handler_candidates(
    ctx: &Ctx,
    graph: &[usize],
    functions: &[Function],
    incoming: &[usize],
    commands: &[Command],
    report: &mut BuildReport,
) {
    let (defs, ids) = (ctx.defs, ctx.ids);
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
}

/// The crates that have a function in the graph.
fn used_crates(ws: &Workspace, functions: &[Function]) -> Vec<Crate> {
    let used: HashSet<&str> = functions.iter().map(|f| f.krate.as_str()).collect();
    ws.packages
        .iter()
        .filter(|p| used.contains(p.name.as_str()))
        .map(|p| Crate {
            id: p.name.clone(),
            name: p.name.clone(),
        })
        .collect()
}

/// The repo record: the input's, with name, badge and version from the config where it sets them.
fn repo_of(input: &Input) -> Repo {
    let cfg = input.config;
    let mut repo = input.repo.clone();
    if let Some(n) = &cfg.repo.name {
        repo.name = n.clone();
    }
    repo.badge = cfg.repo.badge.clone().or(repo.badge);
    repo
}

/// Fills the report's lib-trait, unreached and reached numbers from the finished atlas.
fn measure_reach(
    input: &Input,
    atlas: &Atlas,
    skip_doc: &[bool],
    texts: &[Option<String>],
    test_dirs: &[String],
    example_roots: &reach::ExampleRoots,
    report: &mut BuildReport,
) {
    let ws = input.workspace;
    let outside_ws = ws.outside_workspace_crates();
    report.lib_trait_functions = atlas
        .base
        .functions
        .iter()
        .filter(|f| f.lib_trait.is_some())
        .count();
    let history = atlas_model::History::new(atlas);
    let view = atlas_engine::View::new(history.snapshot(0));
    let u = view.unreached();
    let fn_crate: HashMap<&str, &str> = atlas
        .base
        .functions
        .iter()
        .map(|f| (f.id.as_str(), f.krate.as_str()))
        .collect();
    let mut outside_workspace = 0usize;
    let mut outside_seen: HashSet<&str> = HashSet::new();
    for &id in &u.nowhere {
        if let Some(&k) = fn_crate.get(id)
            && outside_ws.contains(k)
        {
            outside_workspace += 1;
            outside_seen.insert(k);
        }
    }
    let mut outside_workspace_crates: Vec<String> =
        outside_seen.into_iter().map(String::from).collect();
    outside_workspace_crates.sort();
    let nowhere_breakdown = reach::nowhere_breakdown(
        input,
        atlas,
        &view,
        skip_doc,
        texts,
        test_dirs,
        example_roots,
    );
    let unreached_total = u.library.len() + u.under_library.len() + u.nowhere.len();
    report.unreached = Unreached {
        total: unreached_total,
        library: u.library.len(),
        under_library: u.under_library.len(),
        nowhere: u.nowhere.len(),
        library_traits: u
            .traits
            .iter()
            .map(|(t, n)| ((*t).to_string(), *n))
            .collect(),
        outside_workspace,
        outside_workspace_crates,
        nowhere_breakdown,
    };
    report.reached = atlas.base.functions.len().saturating_sub(unreached_total);
    report.reached_ratio = ratio(report.reached, atlas.base.functions.len());
}

pub fn extract(input: &Input) -> (Atlas, BuildReport) {
    extract_with_conditions(input, &conditions::BuildEnv::direct(input.config))
}

/// Like [`extract`], using observed build environment metadata (`target_triple`, `target_cfg`,
/// rust-analyzer provenance) for D2 `#[cfg(...)]` filtering and D5 report provenance.
pub fn extract_with_conditions(input: &Input, env: &conditions::BuildEnv) -> (Atlas, BuildReport) {
    extract_with_mir(input, env, &[])
}

/// Like [`extract_with_conditions`], additionally incorporating compiler-emitted stable MIR units
/// (`rustc --emit=mir`) for direct calls and implicit `Drop::drop` call edges.
pub fn extract_with_mir(
    input: &Input,
    env: &conditions::BuildEnv,
    mir: &[implicit_drop::MirUnit],
) -> (Atlas, BuildReport) {
    extract_compiler(input, env, mir, None)
}

fn extract_compiler(
    input: &Input,
    env: &conditions::BuildEnv,
    mir: &[implicit_drop::MirUnit],
    ir: Option<&mono_ir::Input>,
) -> (Atlas, BuildReport) {
    let start = Instant::now();
    let ix = input.index;
    let ws = input.workspace;
    let members: HashSet<&str> = ws.packages.iter().map(|p| p.name.as_str()).collect();
    let mut report = BuildReport::default();

    let feat_req = workspace::FeatureRequest::from_index_config(input.config.index.as_ref());
    let target_cfg = env.target_cfg.as_ref();
    let resolved = ws.resolve_features(&feat_req, target_cfg, env.target_triple.as_deref());
    report.build_conditions = Some(conditions::build_report(
        env,
        ws,
        &feat_req,
        resolved.as_ref(),
    ));

    // 1. definitions in workspace files
    let mut texts = source_input::read_workspace(input);
    let mut syntax = parse_sources(&texts);
    let mut example_docs = reach::find_example_docs(input, &texts, &syntax);
    let skip_doc = skip_graph_documents(input, &example_docs, &mut report);
    for (di, &skip) in skip_doc.iter().enumerate() {
        if skip {
            let (text, facts) = (texts[di].take(), syntax[di].take());
            if example_docs.example_only[di]
                && let Some(text) = text
            {
                example_docs.sources.insert(di, (text, facts));
            }
        } else if texts[di].is_some() && syntax[di].is_none() {
            report.unparsed.push(ix.documents[di].path.clone());
        }
    }
    let cfg_modules = cfg_module_symbols(ix, &texts);
    let test_dirs = test_module_dirs(ix, &syntax);
    let modules = doc_cfgs(ix, ws, &syntax);
    let doc_cfg_list = &modules.cfgs;
    let doc_test_only: Vec<bool> = ix
        .documents
        .iter()
        .enumerate()
        .map(|(di, d)| {
            if in_test_dir(&test_dirs, &d.path) {
                return true;
            }
            let Some(pkg) = ws.package_of(&d.path) else {
                return false;
            };
            let prod_ctx = cfg::CfgContext {
                test: false,
                features: resolved.as_ref().and_then(|r| r.product.get(&pkg.name)),
                target: target_cfg,
            };
            doc_cfg_list[di].eval(&prod_ctx) == cfg::Tri::False
        })
        .collect();
    let Collected {
        defs,
        prod_non_fn_symbols,
        derived_types,
    } = collect_defs(
        input,
        &members,
        &texts,
        &syntax,
        &cfg_modules,
        &modules,
        &test_dirs,
        resolved.as_ref(),
        target_cfg,
        &mut report,
    );

    // 2. ids: the symbol's path; a path several files define in the graph gets the file appended
    let ids = assign_ids(ix, &defs);
    let by_symbol = index_by_symbol(defs.iter().map(|d| &*d.symbol));

    // 3. adapters, then references → calls by the innermost function around them
    let ctx = Ctx {
        compiler_workspace: ir.map(|input| (input.workspace.as_path(), &feat_req)),
        module_units: modules.units,
        ..Ctx::new(ix, ws, &defs, &ids, &by_symbol, syntax, &texts)
    };
    let (impls, inherited) = trait_impls(&ctx, &members, doc_cfg_list);
    let site_inputs = SiteInputs {
        ctx: &ctx,
        skip_doc: &skip_doc,
        members: &members,
        resolved: resolved.as_ref(),
        target_cfg,
        commands: &input.config.commands,
    };
    report.timings.push(PhaseTiming::new(
        "extract.prepare",
        start,
        &[("definitions", defs.len())],
    ));
    let start = Instant::now();
    // Narrowing trait calls runs independently of adapter discovery.
    let ((dyn_sites, solver, mut narrowed, timing), (chan_origins, mut found)) = par::both(
        || narrowed_impls(&site_inputs, &impls, &inherited),
        || {
            let chan_origins = context::ChanOrigins::analyze(&ctx, &skip_doc);
            let found = adapters::find(&ctx, &chan_origins);
            (chan_origins, found)
        },
    );
    report
        .timings
        .push(PhaseTiming::new("extract.setup", start, &[]));
    report.timings.push(timing);
    let analyze_calls = |timings: &mut Vec<PhaseTiming>| {
        callable::ExecEvidence::analyze(&ctx, &members, &skip_doc, &impls, &found, timings)
    };
    let (mono, exec) = if let Some(ir) = ir.filter(|ir| !ir.files.is_empty()) {
        let mut mono_timings = Vec::new();
        let (mono, exec) = par::both(
            || mono_sites(&ctx, ir, &mut narrowed, &mut mono_timings),
            || analyze_calls(&mut report.timings),
        );
        report.timings.extend(mono_timings);
        (mono, exec)
    } else {
        (None, analyze_calls(&mut report.timings))
    };
    let start = Instant::now();
    let CollectedSites {
        outgoing: out,
        reference_counts: sites,
        processes: process_res,
        drop_stats,
        mir_timings,
        generated,
    } = collect_sites(&site_inputs, &narrowed, &mut found, &exec, mir, mono);
    count_calls(
        &ctx,
        &skip_doc,
        &members,
        &derived_types,
        resolved.as_ref(),
        target_cfg,
        &generated.derives,
        &mut report,
    );
    report.unresolved_process_sites = process_res
        .unresolved
        .iter()
        .map(|&(doc, at)| {
            format!(
                "{}:{}:{}",
                ctx.ix.documents[doc].path,
                at.line + 1,
                at.col + 1
            )
        })
        .collect();
    report
        .timings
        .push(PhaseTiming::new("extract.sites", start, &[]));
    report.timings.extend(mir_timings);
    if !mir.is_empty() {
        report.implicit_drop_resolution = Some(drop_stats);
    }

    // 4. records
    let graph: Vec<usize> = (0..defs.len())
        .filter(|&i| defs[i].role == Role::Graph)
        .collect();
    let threshold = hub_threshold(&graph, &sites);
    report.hub_threshold = threshold;
    let names = display_names(&defs, &graph);
    let functions = build_functions(
        &ctx,
        &graph,
        &names,
        &sites,
        threshold,
        &members,
        &mut report,
        &generated.serde_callbacks,
    );
    let (mut edges, incoming) = build_edges(&defs, &ids, &graph, &out, &mut report);
    let test_targets: Vec<_> = defs
        .iter()
        .zip(&out)
        .map(|(def, sites)| {
            let mut seen = HashSet::new();
            sites
                .iter()
                .filter(|_| def.role != Role::Graph)
                .filter_map(|s| seen.insert(s.to).then_some(s.to))
                .collect()
        })
        .collect();
    let mut timings = [
        "context.transitions",
        "context.prune",
        "context.test_entries",
    ]
    .map(PhaseTiming::empty);
    let test_entry_ctxs = context::attach_edge_contexts(
        &context::ContextInput {
            ctx: &ctx,
            graph: &graph,
            skip_doc: &skip_doc,
            out: &out,
            exec: &exec,
            process_res: &process_res,
            solver: &solver,
            chan_origins: &chan_origins,
            found: &found,
            dyn_sites: &dyn_sites,
            test_targets: &test_targets,
        },
        &mut edges,
        &mut timings,
    );
    report.adapters = found.report;
    let start_tests = Instant::now();
    let tests = build_tests(
        &ctx,
        &out,
        &process_res,
        &prod_non_fn_symbols,
        &members,
        &skip_doc,
        &test_entry_ctxs,
        &process_res.unresolved_tests,
        &mut report,
    );
    timings[2].wall_ms += start_tests.elapsed().as_secs_f64() * 1000.0;
    timings[2].work.insert("testsBuilt", tests.len());
    report.timings.extend(timings);
    let commands = build_commands(
        &ctx,
        found.commands,
        &functions,
        &test_dirs,
        &doc_test_only,
        input.config,
        &mut report,
    );
    mark_handler_candidates(&ctx, &graph, &functions, &incoming, &commands, &mut report);
    let crates = used_crates(ws, &functions);
    let example_roots =
        reach::collect_example_roots(input, &example_docs, &ctx, &members, &impls, &out);

    report.functions = functions.len();
    report.inferred_edge_ratio = ratio(report.inferred_edges, edges.len());
    report.commands = commands.len();
    report.tests = tests.len();
    report.workspace_crates = ws.packages.len();
    report.graph_crates = crates.len();
    report.excluded_crates = reach::excluded_crates(input, &crates, &defs, &tests, &skip_doc);
    let cfg = input.config;
    let atlas = Atlas {
        schema: atlas_model::SCHEMA.into(),
        repo: repo_of(input),
        index: None,
        snapshot: None,
        compile_config: None,
        surfaces: None,
        refs: None,
        no_code: None,
        crates,
        base: Base {
            test_coverage: Some(
                ws.packages
                    .iter()
                    .map(|p| {
                        let mut deps: Vec<_> = p
                            .dep_edges
                            .iter()
                            .flatten()
                            .map(|d| d.package.clone())
                            .chain(p.deps.iter().flatten().cloned())
                            .chain(p.dev_deps.iter().flatten().cloned())
                            .collect();
                        deps.sort_unstable();
                        deps.dedup();
                        atlas_model::schema::TestPackage {
                            name: p.name.clone(),
                            dir: p.dir.clone(),
                            deps: (p.dep_edges.is_some()
                                || (p.deps.is_some() && p.dev_deps.is_some()))
                            .then_some(deps),
                        }
                    })
                    .collect(),
            ),
            commit: input.commit.clone(),
            functions,
            edges,
            commands,
            tests: None,
        },
        commits: None,
        tests: (!tests.is_empty()).then_some(tests),
        couplings: cfg.couplings(),
        policy: Some(cfg.policy().unwrap_or_else(default_policy)),
        ui: cfg.ui(),
        statechart: None,
    };
    let start = Instant::now();
    measure_reach(
        input,
        &atlas,
        &skip_doc,
        &texts,
        &test_dirs,
        &example_roots,
        &mut report,
    );
    report
        .timings
        .push(PhaseTiming::new("extract.reach", start, &[]));
    (atlas, report)
}

/// Whether `raw` is a call to a `#[derive]`-generated impl of a standard derivable trait on a
/// workspace type that carries that derive.
fn is_derived_std_call(raw: &str, derived_types: &HashMap<TypeKey, HashSet<String>>) -> bool {
    let Some(sym) = Symbol::parse(raw) else {
        return false;
    };
    let Some(impl_pos) = sym
        .descriptors
        .iter()
        .position(|d| *d == symbol::Desc::Type("impl".into()))
    else {
        return false;
    };
    let Some((ty, Some(tr))) = sym.impl_of() else {
        return false;
    };
    let tr_name = trait_name(tr);
    if !STD_DERIVE_TRAITS.contains(&tr_name) {
        return false;
    }
    let ty_short = symbol::short_type(ty);
    let ty_name = ty_short.rsplit("::").next().unwrap_or(ty_short);
    let key = (
        sym.package.clone(),
        desc_prefix_key(&sym.descriptors[..impl_pos]),
        ty_name.to_string(),
    );
    derived_types
        .get(&key)
        .is_some_and(|traits| traits.contains(tr_name))
}

/// Sorts the call expressions in the graph's functions by what the index says they call.
#[allow(clippy::too_many_arguments)]
fn count_calls(
    ctx: &Ctx,
    skip_doc: &[bool],
    members: &HashSet<&str>,
    derived_types: &HashMap<TypeKey, HashSet<String>>,
    resolved: Option<&workspace::ResolvedFeatures>,
    target_cfg: Option<&cfg::TargetCfg>,
    derived_mir: &HashMap<(usize, Pos), bool>,
    report: &mut BuildReport,
) {
    let defined: HashSet<&str> = ctx
        .ix
        .documents
        .iter()
        .flat_map(|d| d.defs.iter().map(|x| &*x.symbol))
        .collect();
    let mut c = CallSites::default();
    let mut dc = DerivedCalls::default();
    let mut no_symbol_inactive_cfg = 0usize;
    let mut no_symbol_unknown_cfg = 0usize;
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        let Some(syn) = ctx.syntax[di].as_ref().filter(|_| !skip_doc[di]) else {
            continue;
        };
        let cfg_context = site_cfg_context(ctx.ws.package_of(&d.path), resolved, target_cfg, false);
        for call in &syn.calls {
            let Some(from) = ctx.enclosing(di, call.at).filter(|&i| ctx.is_graph(i)) else {
                continue;
            };
            let unresolved = match ctx.symbol_at(di, call.at) {
                // a constructor: `Some(x)`, `Wrapper(x)`
                Some(raw) if !raw.ends_with(").") => continue,
                Some(raw) => {
                    let ours =
                        Symbol::parse(raw).is_some_and(|s| members.contains(s.package.as_str()));
                    if !ours {
                        c.external += 1;
                        None
                    } else if defined.contains(raw) {
                        c.workspace += 1;
                        None
                    } else {
                        c.no_definition += 1;
                        if is_derived_std_call(raw, derived_types) {
                            c.no_definition_derived += 1;
                            dc.total += 1;
                            if let Some(&linked) = derived_mir.get(&(from, call.at)) {
                                dc.resolved += 1;
                                dc.linked += usize::from(linked);
                            } else {
                                dc.unresolved += 1;
                                *dc.unresolved_reasons
                                    .entry("missing_mir_body".into())
                                    .or_default() += 1;
                                dc.unresolved_sites.push(format!(
                                    "{}:{} {} (missing_mir_body)",
                                    d.path,
                                    call.at.line + 1,
                                    call.name
                                ));
                            }
                        }
                        Some("no definition")
                    }
                }
                None if d.locals.binary_search(&call.at).is_ok() => {
                    c.local += 1;
                    None
                }
                None => {
                    c.no_symbol += 1;
                    let cfgs = syn.cfgs_at(call.at);
                    if !cfgs.is_empty() {
                        match cfg::CfgExpr::all(cfgs).eval(&cfg_context) {
                            cfg::Tri::False => no_symbol_inactive_cfg += 1,
                            cfg::Tri::Unknown => no_symbol_unknown_cfg += 1,
                            cfg::Tri::True => {}
                        }
                    }
                    Some("no symbol")
                }
            };
            c.total += 1;
            if let Some(why) = unresolved {
                report.unresolved_call_sites.push(format!(
                    "{}:{} {} ({why})",
                    d.path,
                    call.at.line + 1,
                    call.name
                ));
            }
        }
    }
    let raw_no_definition_other = c.no_definition.saturating_sub(c.no_definition_derived);
    let derived_remaining = dc.partial + dc.unresolved;
    let remaining_after_derived = c.no_symbol + raw_no_definition_other + derived_remaining;
    report.unresolved_calls = c.no_symbol + c.no_definition;
    report.unresolved_call_ratio = ratio(report.unresolved_calls, c.total);
    report.unresolved_call_breakdown = UnresolvedCallBreakdown {
        raw_no_definition: c.no_definition,
        raw_no_definition_derived: c.no_definition_derived,
        raw_no_definition_other,
        derived_resolved: dc.resolved,
        derived_remaining,
        no_symbol: c.no_symbol,
        no_symbol_inactive_cfg,
        no_symbol_unknown_cfg,
        no_symbol_other: c.no_symbol - no_symbol_inactive_cfg - no_symbol_unknown_cfg,
        remaining_after_derived,
        remaining_after_derived_ratio: ratio(remaining_after_derived, c.total),
    };
    report.call_sites = c;
    report.derived_calls = dc;
}

/// Condition label attached to a call site before edge folding.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Guard {
    /// Display text before the final edge label is clipped.
    pub label: String,
    /// Full identity when the display omits a long match scrutinee.
    pub full: Option<String>,
}

type SiteCond = Vec<Guard>;

impl Guard {
    pub(crate) fn from_cond(c: &syntax::Cond) -> Self {
        Self {
            label: c.label.clone(),
            full: c.full.clone(),
        }
    }
}

/// The places one edge is written, (line, column) -> the deepest loop nesting seen there.
type Places = BTreeMap<(u32, Option<u32>), Option<u32>>;

/// One place a function reaches another.
#[derive(Debug, Clone)]
pub(crate) struct Site {
    pub to: usize,
    pub kind: EdgeKind,
    pub cond: Option<SiteCond>,
    pub via: Option<String>,
    pub inferred: bool,
    /// where the call is written, when the site is a reference in the source
    pub site: Option<CallSite>,
}

/// What the adapters look things up in.
pub(crate) struct Ctx<'a> {
    pub ix: &'a Index,
    pub ws: &'a Workspace,
    compiler_workspace: Option<(&'a std::path::Path, &'a workspace::FeatureRequest)>,
    defs: &'a [Def],
    pub ids: &'a [String],
    by_symbol: &'a HashMap<&'a str, Vec<usize>>,
    pub syntax: Vec<Option<syntax::Syntax>>,
    /// per document: functions sorted by start
    per_doc: Vec<Vec<usize>>,
    fn_ranges: Vec<syntax::RangeIndex>,
    line_starts: Vec<Vec<usize>>,
    /// per document: reference position → symbol
    refs_at: Vec<HashMap<Pos, &'a str>>,
    /// (document, name position) → function
    def_at: HashMap<(usize, Pos), usize>,
    texts: &'a [Option<String>],
    /// per document: the cargo target its code is compiled in, as (package, target) indexes
    targets: Vec<Option<BuildUnit>>,
    module_units: Vec<BTreeMap<BuildUnit, cfg::CfgExpr>>,
    /// per document: `const`/`static` initializer ranges sorted by `(start, Reverse(end))`
    const_inits: Vec<Vec<Range>>,
}

/// Where the modules of a target's root file live: `src/lib.rs` → `src/`, `src/bin/uv.rs` →
/// `src/bin/uv/`.
fn module_dir(src_path: &str) -> String {
    let (dir, base) = src_path.rsplit_once('/').unwrap_or(("", src_path));
    let stem = base.strip_suffix(".rs").unwrap_or(base);
    let dir = if dir.is_empty() {
        String::new()
    } else {
        format!("{dir}/")
    };
    if ["main", "lib", "mod"].contains(&stem) {
        dir
    } else {
        format!("{dir}{stem}/")
    }
}

pub(crate) const LIB_KINDS: [&str; 6] =
    ["lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"];

/// The target of a package whose code `file` is: the one it is the root file of, else the one whose
/// module folder holds it most closely. `None` when two targets share that folder (`src/main.rs`
/// next to `src/lib.rs`).
fn target_of(p: &workspace::Package, file: &str) -> Option<usize> {
    if let Some(t) = p.targets.iter().position(|t| t.src_path == file) {
        return Some(t);
    }
    let dirs: Vec<(usize, String)> = p
        .targets
        .iter()
        .enumerate()
        .map(|(i, t)| (i, module_dir(&t.src_path)))
        .filter(|(_, d)| file.starts_with(d.as_str()))
        .collect();
    let longest = dirs.iter().map(|(_, d)| d.len()).max()?;
    let mut best = dirs.iter().filter(|(_, d)| d.len() == longest);
    let (t, _) = best.next()?;
    best.next().is_none().then_some(*t)
}

/// The first segment of the path the name at `col` ends (`uv` for `uv::cli::main`), and the
/// name itself.
fn path_at(line: &str, col: usize) -> Option<(&str, &str)> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let rest = line.get(col..)?;
    let name = &rest[..rest.find(|c: char| !word(c)).unwrap_or(rest.len())];
    let mut head = name;
    let mut before = line.get(..col)?;
    while let Some(b) = before.trim_end().strip_suffix("::") {
        let b = b.trim_end();
        let start = b.rfind(|c: char| !word(c)).map_or(0, |i| i + 1);
        if start == b.len() {
            break;
        }
        head = &b[start..];
        before = &b[..start];
    }
    Some((head, name))
}

fn through_crate(line: &str, at: Pos, syntax: Option<&syntax::Syntax>, crate_name: &str) -> bool {
    path_at(line, at.col as usize).is_some_and(|(head, _)| {
        let head = syntax
            .and_then(|s| s.uses.iter().find(|(n, _)| n == head))
            .and_then(|(_, path)| path.first())
            .map_or(head, String::as_str);
        head == crate_name
    })
}

fn closest_function(
    ix: &Index,
    doc: usize,
    candidates: impl Iterator<Item = usize>,
    doc_of: impl Fn(usize) -> usize,
) -> Option<usize> {
    candidates.max_by_key(|&i| {
        let target = doc_of(i);
        (
            target == doc,
            shared_dirs(&ix.documents[target].path, &ix.documents[doc].path),
            std::cmp::Reverse(i),
        )
    })
}

impl<'a> Ctx<'a> {
    fn new(
        ix: &'a Index,
        ws: &'a Workspace,
        defs: &'a [Def],
        ids: &'a [String],
        by_symbol: &'a HashMap<&'a str, Vec<usize>>,
        syntax: Vec<Option<syntax::Syntax>>,
        texts: &'a [Option<String>],
    ) -> Self {
        let targets = ix
            .documents
            .iter()
            .map(|d| {
                let pkg = ws.package_of(&d.path)?;
                let p = ws.packages.iter().position(|p| std::ptr::eq(p, pkg))?;
                Some((p, target_of(&ws.packages[p], &d.path)?))
            })
            .collect();
        let mut per_doc: Vec<Vec<usize>> = vec![Vec::new(); ix.documents.len()];
        let mut def_at = HashMap::new();
        for (i, d) in defs.iter().enumerate() {
            per_doc[d.doc].push(i);
            def_at.insert((d.doc, d.at), i);
        }
        for v in &mut per_doc {
            v.sort_by_key(|&i| (defs[i].range.start, std::cmp::Reverse(defs[i].range.end)));
        }
        let fn_ranges = per_doc
            .iter()
            .map(|v| syntax::RangeIndex::new(v.iter().map(|&i| defs[i].range)))
            .collect();
        let line_starts = texts
            .iter()
            .map(|t| {
                let t = t.as_deref().unwrap_or_default();
                std::iter::once(0)
                    .chain(t.match_indices('\n').map(|(i, _)| i + 1))
                    .take_while(|&i| i < t.len())
                    .collect()
            })
            .collect();
        let refs_at = ix
            .documents
            .iter()
            .map(|d| d.refs.iter().map(|r| (r.at, &*r.symbol)).collect())
            .collect();
        let const_inits = ix
            .documents
            .iter()
            .enumerate()
            .map(|(di, d)| {
                let mut v: Vec<Range> = if let Some(s) = &syntax[di] {
                    s.consts.iter().map(|c| c.init).collect()
                } else {
                    let lines: Option<Vec<&str>> =
                        texts[di].as_deref().map(|t| t.lines().collect());
                    d.defs
                        .iter()
                        .filter(|def| {
                            let kind = ix.kind(&def.symbol);
                            if kind.is_function()
                                || matches!(
                                    kind,
                                    Kind::Field
                                        | Kind::Type
                                        | Kind::Trait
                                        | Kind::Module
                                        | Kind::Variant
                                )
                            {
                                return false;
                            }
                            let sig = ix.symbols.get(&def.symbol).and_then(|i| i.sig.as_deref());
                            let line = lines
                                .as_ref()
                                .and_then(|ls| ls.get(def.at.line as usize).copied());
                            (kind.is_const_or_static()
                                || (def.symbol.ends_with('.')
                                    && !def.symbol.ends_with(").")
                                    && (sig.is_some_and(is_const_or_static_sig)
                                        || line.is_some_and(is_const_or_static_sig))))
                                && def.range.start < def.range.end
                        })
                        .map(|def| def.range)
                        .collect()
                };
                v.sort_by_key(|r| (r.start, std::cmp::Reverse(r.end)));
                v
            })
            .collect();
        Self {
            ix,
            ws,
            defs,
            ids,
            by_symbol,
            syntax,
            per_doc,
            fn_ranges,
            line_starts,
            refs_at,
            def_at,
            texts,
            targets,
            module_units: vec![BTreeMap::new(); ix.documents.len()],
            const_inits,
            compiler_workspace: None,
        }
    }

    /// The innermost function whose item holds `at`.
    pub fn enclosing(&self, doc: usize, at: Pos) -> Option<usize> {
        self.fn_ranges[doc]
            .find(at, |_| true)
            .map(|i| self.per_doc[doc][i])
    }

    /// Whether `at` in `doc` falls inside a `const` or `static` initializer declared inside
    /// `func` (and not enclosing `func`, as when `func` is a nested `fn` inside a `const`/`static`).
    pub fn in_local_const_init(&self, doc: usize, at: Pos, func: usize) -> bool {
        let fn_range = self.defs[func].range;
        let inits = &self.const_inits[doc];
        let end = inits.partition_point(|r| r.start <= at);
        inits[..end].iter().rev().any(|init| {
            init.contains(at) && fn_range.start <= init.start && init.end <= fn_range.end
        })
    }

    /// Whether `at` in `doc` falls inside a nested `const`/`static` initializer strictly inside
    /// `outer_init`.
    pub fn in_nested_const_init(&self, doc: usize, at: Pos, outer_init: Range) -> bool {
        let inits = &self.const_inits[doc];
        let end = inits.partition_point(|r| r.start <= at);
        inits[..end].iter().rev().any(|init| {
            init.contains(at)
                && *init != outer_init
                && outer_init.start <= init.start
                && init.end <= outer_init.end
        })
    }

    /// The function a symbol named at `at` in `doc` is; with several (one per binary), the one
    /// nearest `doc`. rust-analyzer gives the items of a package's targets the same symbol, so
    /// `uv::main` called from `src/bin/uv.rs` has the library's `main` and the binary's own: the
    /// code of a target reaches its own items and the library's, and a path through the library's
    /// name (`uv::main`, or a name a `use uv::…` brings in) or one that would name the calling
    /// function itself goes to the library.
    pub fn resolve(&self, symbol: &str, doc: usize, at: Pos) -> Option<usize> {
        let all = self.by_symbol.get(symbol)?;
        if all.len() == 1 {
            return Some(all[0]);
        }
        let narrowed = self.by_target(all, doc, at);
        let c = narrowed.as_deref().unwrap_or(all);
        if c.len() == 1 {
            return Some(c[0]);
        }
        let production = self
            .enclosing(doc, at)
            .is_none_or(|i| self.defs[i].role == Role::Graph);
        let cfg_variant = c.iter().copied().filter(|&i| {
            let d = &self.defs[i];
            (d.role == Role::Graph) == production
                && !d.cfg.is_unconditional()
                && c.iter()
                    .any(|&j| self.defs[j].doc == d.doc && self.defs[j].role != d.role)
        });
        if let [only] = cfg_variant.collect::<Vec<_>>().as_slice() {
            return Some(*only);
        }
        if let Some(i) = self.resolve_in_scope(c, doc, at) {
            return Some(i);
        }
        closest_function(self.ix, doc, c.iter().copied(), |i| self.defs[i].doc)
    }

    /// Break same-file ties by the scope that declares each candidate. Items declared in a
    /// function are visible throughout that function, including before the declaration.
    fn resolve_in_scope(&self, candidates: &[usize], doc: usize, at: Pos) -> Option<usize> {
        use std::cmp::Reverse;

        let local = candidates
            .iter()
            .copied()
            .filter(|&i| self.defs[i].doc == doc);
        local.clone().nth(1)?;
        let functions = &self.per_doc[doc];
        local
            .filter_map(|i| {
                let item = self.defs[i].range;
                let before = functions.partition_point(|&j| self.defs[j].range.start < item.start);
                let scope = functions[..before]
                    .iter()
                    .rev()
                    .map(|&j| self.defs[j].range)
                    .find(|r| r.contains(item.start) && item.end <= r.end);
                if scope.is_some_and(|r| !r.contains(at)) {
                    return None;
                }
                Some((scope.map(|r| (r.start, Reverse(r.end))), Reverse(i)))
            })
            .max()
            .map(|(_, Reverse(i))| i)
    }

    /// The candidates the code at `at` can reach when they are in different targets of one
    /// package (see [`Ctx::resolve`]); `None` to leave them as they are.
    fn by_target(&self, c: &[usize], doc: usize, at: Pos) -> Option<Vec<usize>> {
        let (pkg, here) = self.target_of_doc(doc)?;
        let of = |i: usize| {
            self.target_of_doc(self.defs[i].doc)
                .filter(|(p, _)| *p == pkg)
        };
        let first = of(c[0])?;
        if c.iter().all(|&i| of(i) == Some(first)) {
            return None;
        }
        let p = &self.ws.packages[pkg];
        let lib = p
            .targets
            .iter()
            .position(|t| t.kind.iter().any(|k| LIB_KINDS.contains(&k.as_str())));
        let own: Vec<usize> = c
            .iter()
            .copied()
            .filter(|&i| of(i).map(|(_, t)| t) == Some(here))
            .collect();
        let Some(lib) = lib.filter(|&l| l != here) else {
            return (!own.is_empty()).then_some(own);
        };
        let in_lib: Vec<usize> = c
            .iter()
            .copied()
            .filter(|&i| of(i).map(|(_, t)| t) == Some(lib))
            .collect();
        if own.is_empty() || in_lib.is_empty() {
            let reach: Vec<usize> = own.into_iter().chain(in_lib).collect();
            return (!reach.is_empty()).then_some(reach);
        }
        let lib_name = p.targets[lib].name.replace('-', "_");
        let line = self.line(doc, at.line).unwrap_or("");
        let through_lib = through_crate(line, at, self.syntax[doc].as_ref(), &lib_name);
        let caller = self.enclosing(doc, at);
        let itself = own.iter().any(|&i| Some(i) == caller);
        Some(if through_lib || itself { in_lib } else { own })
    }

    pub fn is_graph(&self, i: usize) -> bool {
        self.defs[i].role == Role::Graph
    }

    pub fn target_of_doc(&self, doc: usize) -> Option<BuildUnit> {
        let units = &self.module_units[doc];
        match units.len() {
            0 => self.targets[doc],
            1 => units.keys().next().copied(),
            _ => None,
        }
    }

    fn active_in_program(
        &self,
        doc: usize,
        cfg: &cfg::CfgExpr,
        prog: &workspace::ProgramFeatures,
        target: Option<&cfg::TargetCfg>,
    ) -> bool {
        let units = &self.module_units[doc];
        prog.units.iter().any(|&unit| {
            if !self.doc_in_target(doc, unit) {
                return false;
            }
            let features = prog.features.get(&self.ws.packages[unit.0].name);
            let context = cfg::CfgContext {
                test: false,
                features,
                target,
            };
            cfg.eval(&context) != cfg::Tri::False
                && units
                    .get(&unit)
                    .is_none_or(|cfg| cfg.eval(&context) != cfg::Tri::False)
        })
    }

    fn doc_in_target(&self, doc: usize, (pi, ti): BuildUnit) -> bool {
        let units = &self.module_units[doc];
        if !units.is_empty() {
            return units.contains_key(&(pi, ti));
        }
        if let Some(unit) = self.targets[doc] {
            return unit == (pi, ti);
        }
        let path = &self.ix.documents[doc].path;
        let pkg = &self.ws.packages[pi];
        self.ws
            .package_of(path)
            .is_some_and(|p| std::ptr::eq(p, pkg))
            && path.starts_with(&module_dir(&pkg.targets[ti].src_path))
    }

    fn call_at(&self, doc: usize, at: Pos) -> Option<&syntax::Call> {
        let calls = &self.syntax[doc].as_ref()?.calls;
        calls
            .get(calls.partition_point(|c| c.at < at))
            .filter(|c| c.at == at)
    }

    pub fn symbol_at(&self, doc: usize, at: Pos) -> Option<&'a str> {
        self.refs_at[doc].get(&at).copied()
    }

    fn impl_lib_trait(&self, i: usize, members: &HashSet<&str>) -> Option<String> {
        let d = &self.defs[i];
        let (_, Some(written)) = d.sym.impl_of()? else {
            return None;
        };
        let im = self.syntax[d.doc]
            .as_ref()?
            .impls
            .iter()
            .filter(|im| im.range.contains(d.at))
            .max_by_key(|im| im.range.start)?;
        let (name, at) = im.trait_.as_ref()?;
        let tr = Symbol::parse(self.symbol_at(d.doc, *at)?)?;
        // the impl the index names the method under, not one around it
        if members.contains(tr.package.as_str()) || trait_name(written) != name {
            return None;
        }
        Some(tr.path())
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
                self.resolve(&r.symbol, doc, r.at)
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

    /// A document's source text (`None` for files outside the workspace).
    pub fn text(&self, doc: usize) -> Option<&'a str> {
        self.texts[doc].as_deref()
    }

    pub fn line(&self, doc: usize, line: u32) -> Option<&'a str> {
        let starts = &self.line_starts[doc];
        let i = line as usize;
        let start = *starts.get(i)?;
        let text = self.text(doc)?;
        let end = starts.get(i + 1).copied().unwrap_or(text.len());
        text[start..end].lines().next()
    }

    pub fn range(&self, i: usize) -> Range {
        self.defs[i].range
    }

    pub fn fn_at(&self, i: usize) -> Pos {
        self.defs[i].at
    }

    pub fn def_count(&self) -> usize {
        self.defs.len()
    }

    pub fn summary(&self, i: usize) -> Option<String> {
        self.ix
            .symbols
            .get(&self.defs[i].symbol)
            .and_then(|s| s.doc.as_deref())
            .and_then(atlas_common::source::first_sentence)
    }

    /// All branch and match guards enclosing this position within the function, outermost first.
    pub fn cond_at(&self, doc: usize, at: Pos, func: usize) -> Option<SiteCond> {
        let f = self.defs[func].range;
        let syn = self.syntax[doc].as_ref()?;
        let mut guards: Vec<_> = syn
            .cond_ranges
            .matches(at)
            .into_iter()
            .map(|i| &syn.conds[i])
            .filter(|c| f.start <= c.range.start && c.range.end <= f.end)
            .collect();
        guards.sort_by_key(|c| (c.range.start, std::cmp::Reverse(c.range.end)));
        (!guards.is_empty()).then(|| guards.into_iter().map(Guard::from_cond).collect())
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

/// Resolves `(package_name, bin_target_name)` to the `Role::Graph` `Def` index of that package's
/// binary `main` function.
pub(crate) fn bin_main_def(
    ctx: &Ctx,
    defs: &[Def],
    pkg_name: &str,
    bin_name: &str,
) -> Option<usize> {
    let pkg = ctx.ws.packages.iter().find(|p| p.name == pkg_name)?;
    let target = pkg
        .targets
        .iter()
        .find(|t| t.kind.iter().any(|k| k == "bin") && t.name == bin_name)?;
    defs.iter().position(|d| {
        d.role == Role::Graph
            && ctx.ix.documents[d.doc].path == target.src_path
            && d.symbol.ends_with(" main().")
    })
}

/// Binary names invoked via `CARGO_BIN_EXE_<name>` in test code.
fn test_bin_exes(ctx: &Ctx, test_dirs: &[String], doc_test_only: &[bool]) -> HashSet<String> {
    let mut names = HashSet::new();
    for (di, d) in ctx.ix.documents.iter().enumerate() {
        let Some(syn) = &ctx.syntax[di] else {
            continue;
        };
        let in_test_doc = ctx.ws.in_package(&d.path).starts_with("tests/")
            || doc_test_only.get(di).copied().unwrap_or(false)
            || test_dirs.iter().any(|t| {
                d.path
                    .strip_prefix(t.as_str())
                    .is_some_and(|rest| rest == ".rs" || rest.starts_with('/'))
            });
        for (pos, s) in &syn.strings {
            let Some(bin) = s.strip_prefix("CARGO_BIN_EXE_") else {
                continue;
            };
            if in_test_doc || ctx.enclosing(di, *pos).is_some_and(|i| !ctx.is_graph(i)) {
                names.insert(bin.to_string());
            }
        }
    }
    names
}

/// One command per binary target: its `main`. A binary that requires a non-default cargo feature
/// and is invoked via `CARGO_BIN_EXE_<name>` in test code goes into the `시험 도구` group.
fn bin_commands(
    ctx: &Ctx,
    functions: &[Function],
    test_dirs: &[String],
    doc_test_only: &[bool],
) -> Vec<Command> {
    let test_bins = test_bin_exes(ctx, test_dirs, doc_test_only);
    let mut out = Vec::new();
    for p in &ctx.ws.packages {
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
            let group = if t.optional_feature && test_bins.contains(&t.name) {
                "시험 도구"
            } else {
                "실행 파일"
            };
            out.push(Command {
                id: format!("bin:{}", t.name),
                group: group.into(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn out_of_line_test_modules() {
        assert_eq!(
            test_module_dir("src/a/b.rs", "tests", None),
            "src/a/b/tests"
        );
        assert_eq!(
            test_module_dir("src/a/mod.rs", "tests", None),
            "src/a/tests"
        );
        assert_eq!(test_module_dir("src/lib.rs", "t", None), "src/t");
        assert_eq!(test_module_dir("lib.rs", "t", None), "t");
        assert_eq!(test_module_dir("src/a.rs", "x", Some("t/x.rs")), "src/t/x");
    }

    #[test]
    fn targets_and_paths() {
        assert_eq!(module_dir("crates/uv/src/lib.rs"), "crates/uv/src/");
        assert_eq!(
            module_dir("crates/uv/src/bin/uv.rs"),
            "crates/uv/src/bin/uv/"
        );
        assert_eq!(module_dir("main.rs"), "");
        let t = |name: &str, kind: &str, src: &str| workspace::Target {
            name: name.into(),
            kind: vec![kind.into()],
            src_path: src.into(),
            optional_feature: false,
            required_features: Vec::new(),
        };
        let p = workspace::Package {
            name: "uv".into(),
            dir: "crates/uv".into(),
            description: None,
            targets: vec![
                t("uv", "lib", "crates/uv/src/lib.rs"),
                t("uv", "bin", "crates/uv/src/bin/uv.rs"),
                t("uvx", "bin", "crates/uv/src/bin/uvx.rs"),
            ],
            deps: None,
            dev_deps: None,
            features: None,
            dep_edges: None,
        };
        assert_eq!(target_of(&p, "crates/uv/src/bin/uv.rs"), Some(1));
        assert_eq!(target_of(&p, "crates/uv/src/bin/uvx/util.rs"), Some(2));
        assert_eq!(target_of(&p, "crates/uv/src/commands/mod.rs"), Some(0));
        // src/main.rs next to src/lib.rs: the modules under src/ could be either's
        let both = workspace::Package {
            targets: vec![t("a", "lib", "src/lib.rs"), t("a", "bin", "src/main.rs")],
            ..p
        };
        assert_eq!(target_of(&both, "src/main.rs"), Some(1));
        assert_eq!(target_of(&both, "src/cli.rs"), None);
        assert_eq!(
            path_at("    uv_main(args)", 4),
            Some(("uv_main", "uv_main"))
        );
        assert_eq!(
            path_at("    ::uv::cli :: main(args)", 17),
            Some(("uv", "main"))
        );
        assert_eq!(path_at("x = Box::pin(f())", 13), Some(("f", "f")));
    }

    #[test]
    fn ratios() {
        assert_eq!(ratio(35, 3220), 0.0109);
        assert_eq!(ratio(1, 3), 0.3333);
        assert_eq!(ratio(0, 0), 0.0);
    }

    #[test]
    fn build_edges_cond_corners_and_field_preservation() {
        let make_def = |name: &str| Def {
            symbol: format!("rust-analyzer cargo demo 0.1.0 {name}().").into(),
            sym: Symbol::parse(&format!("rust-analyzer cargo demo 0.1.0 {name}().")).unwrap(),
            doc: 0,
            at: Pos { line: 0, col: 0 },
            range: Range {
                start: Pos { line: 0, col: 0 },
                end: Pos { line: 1, col: 0 },
            },
            item: source::Item {
                line: 1,
                code: format!("fn {name}() {{}}"),
                attrs: String::new(),
            },
            role: Role::Graph,
            integration: false,
            cfg: cfg::CfgExpr::True,
        };
        let cond = |label: &str, full: Option<&str>| {
            Some(vec![Guard {
                label: label.into(),
                full: full.map(String::from),
            }])
        };
        let site = |to: usize, kind: EdgeKind, c: Option<SiteCond>, via: Option<&str>, inf| Site {
            to,
            kind,
            cond: c,
            via: via.map(String::from),
            inferred: inf,
            site: None,
        };

        let names = [
            "caller",
            "first_meta",
            "three_sites",
            "long_distinct",
            "elided_vs_if",
        ];
        let defs: Vec<Def> = names.iter().map(|n| make_def(n)).collect();
        let ids: Vec<String> = names.iter().map(|n| format!("demo::{n}")).collect();
        let graph: Vec<usize> = (0..defs.len()).collect();
        let clipped = "[shared_long_condition_prefix_exceeding_sixty_characters_00…";

        let mut out: Vec<Vec<Site>> = vec![Vec::new(); defs.len()];
        out[0] = vec![
            // Each kind keeps its own condition and representative evidence.
            site(1, EdgeKind::Dyn, cond("[left]", None), Some("via-1"), true),
            site(
                1,
                EdgeKind::Call,
                cond("[right]", None),
                Some("via-2"),
                false,
            ),
            site(
                1,
                EdgeKind::Call,
                cond("[right]", None),
                Some("indirect"),
                true,
            ),
            // Sticky omission across 3 sites ([a], [b], [a])
            site(2, EdgeKind::Call, cond("[a]", None), None, false),
            site(2, EdgeKind::Call, cond("[b]", None), None, false),
            site(2, EdgeKind::Call, cond("[a]", None), None, false),
            // Distinct source guards would clip to the same display prefix
            site(
                3,
                EdgeKind::Call,
                cond(&format!("{clipped}left]"), None),
                None,
                false,
            ),
            site(
                3,
                EdgeKind::Call,
                cond(&format!("{clipped}right]"), None),
                None,
                false,
            ),
            // Elided long-scrutinee match arm vs `if` with identical display label
            site(
                4,
                EdgeKind::Call,
                cond("[flag]", Some("[long_scrutinee_expr = flag]")),
                None,
                false,
            ),
            site(4, EdgeKind::Call, cond("[flag]", None), None, false),
        ];

        let mut report = BuildReport::default();
        let (edges, incoming) = build_edges(&defs, &ids, &graph, &out, &mut report);

        assert_eq!(
            edges.iter().map(|e| e.to.as_str()).collect::<Vec<_>>(),
            [
                "demo::first_meta",
                "demo::first_meta",
                "demo::three_sites",
                "demo::long_distinct",
                "demo::elided_vs_if"
            ]
        );
        assert_eq!(incoming, [0, 2, 1, 1, 1]);
        assert_eq!(report.inferred_edges, 1);
        assert_eq!(report.edges.get("dyn"), Some(&1));
        assert_eq!(report.edges.get("call"), Some(&4));
        assert_eq!(edges[0].kind, EdgeKind::Dyn);
        assert_eq!(edges[0].via.as_deref(), Some("via-1"));
        assert_eq!(edges[0].conf, Some(Confidence::Inferred));
        assert_eq!(edges[0].ctx, None);
        assert_eq!(edges[0].cond.as_deref(), Some("[left]"));
        assert_eq!(edges[1].cond.as_deref(), Some("[right]"));
        assert_eq!(edges[1].via.as_deref(), Some("via-2"));
        assert_eq!(edges[1].conf, None);
        assert!(edges[2..].iter().all(|e| e.cond.is_none()));
    }
}

#[cfg(test)]
extern crate self as atlas_extract;
#[cfg(test)]
#[path = "../tests/parity/mod.rs"]
mod parity;
