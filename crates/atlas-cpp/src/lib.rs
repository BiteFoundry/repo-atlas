//! Builds repo-atlas data (docs/DATA-SCHEMA.md) from a C or C++ repository: its compile commands
//! (found, or made by a CMake configure), libclang and the source files (docs/PLAN-cpp.md).
//!
//! - functions: every function, method, constructor, destructor and function template defined
//!   with a body in a repository file outside system headers and excluded paths, merged across
//!   translation units by USR (a template is one function; its instantiations are not)
//! - edges: a call in a body is a `call`; a virtual call also reaches every repository override
//!   of the called method (`dyn`, `conf: inferred`); calls in lambdas and local classes belong
//!   to the function around them; a call in a template that depends on its parameters goes to the
//!   repository functions its name can mean (`conf: inferred`)
//! - crates: the CMake targets (executables and libraries, File API codemodel v2), otherwise the
//!   top folders
//! - commands: one per `main` (group "실행 파일"), the CLI commands of `cli.rs` (group "CLI"),
//!   and atlas.toml's
//!
//! The same compile commands and sources always give the same data, whatever the number of
//! parsing processes.
#![forbid(unsafe_code)]

pub mod cache;
pub mod cache_ops;
pub mod cdb;
pub mod cli;
pub mod compdb;
mod context;
pub mod extract_meta;
pub mod history;
pub mod http;
pub mod indirect;
pub mod libclang;
mod member_ptr;
pub mod parse;
pub mod paths;
mod pch;
pub mod poly;
pub mod progress;
pub mod py_bridge;
mod refs;
mod sfinae;
pub(crate) mod sorted_vec;
pub mod tables;
pub mod tcl_bridge;
pub mod tests_api;
mod tpl_inst;
pub mod vendored;
pub mod vfs;

mod assembly;
mod build;
mod cost;
mod direct;
mod gather;
mod merge;
mod mono;
mod placement;
mod queue;
mod records;
mod report;
mod shard_gather;
mod targets;
mod template_context;
#[cfg(test)]
mod tests;
mod worker;

use assembly::assemble;
use atlas_common::config::Config;
use atlas_model::schema::{Atlas, BaseCommit, Repo};
use merge::Merged;
use placement::{Near, pick_definition};
use report::phase;

pub use report::{
    Adapters, BuildReport, CallSites, IncludePath, IrSkipped, Laps, PchGroupStat, PchKindStats,
    PchStats, PhaseTiming, UnitCoverage, parse_proc_status_vmhwm, pch_text, text,
};
use std::path::{Path, PathBuf};
use std::time::Instant;
use targets::Targets;

pub use build::{check_options, estimate_cpp, selected_compile_units};
pub use cache::{EXTRACT_VERSION, PruneOptions, PruneReport, prune_cache};
pub use cache_ops::{
    CacheInspectReport, CacheOverview, CacheStatsReport, CacheVerifyReport, CorruptEntry,
    EntriesStats, KindStats, ManifestCounts, MetaStats, MissSample, PchStoreStats, SaltStats,
    cache_stats, inspect_cache, verify_cache,
};
pub use cdb::{
    AuditIssue, AuditOptions, AuditReport, IssueClass, IssueSample, SemanticOptions,
    SemanticReport, audit_with,
};
pub use cost::EstimateReport;
pub use worker::worker_lines;

/// Starts one worker process: a command that runs [`worker_lines`] on its stdin and stdout
/// (`repo-atlas cpp-worker`).
pub type WorkerCommand = dyn Fn() -> std::process::Command + Sync;

pub struct Options<'a> {
    /// the repository folder
    pub dir: PathBuf,
    /// `--compile-commands`: wins over atlas.toml's `[cpp] compile_commands`
    pub compile_commands: Option<PathBuf>,
    /// how many processes parse translation units at the same time
    pub jobs: usize,
    /// how to start a parsing process; without one everything is parsed in this process
    pub worker: Option<&'a WorkerCommand>,
    pub repo: Repo,
    pub commit: BaseCommit,
    pub config: &'a Config,
}

/// Active `libclang` library observed when loaded for a build (no cross-call success cache).
pub(crate) struct LibclangInfo {
    pub path: Option<String>,
    pub abi: u32,
}

/// Loads `libclang` once under [`lock`] and returns its resolved path and `libatlas_clang` ABI
/// (`0` for standard upstream `libclang`). A failed load is remembered because the clang crate
/// rejects a second load attempt in the same process.
pub(crate) fn probe_libclang() -> Result<LibclangInfo, String> {
    probe_libclang_then(|_| ()).map(|(info, ())| info)
}

/// [`probe_libclang`], then `f` with that load of libclang.
pub(crate) fn probe_libclang_then<T>(
    f: impl FnOnce(&clang::Clang) -> T,
) -> Result<(LibclangInfo, T), String> {
    static FAILED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let _guard = lock();
    if let Some(e) = FAILED.get() {
        return Err(e.clone());
    }
    let clang = clang::Clang::new().map_err(|e| {
        let e = format!(
            "libclang을 불러오지 못함 ({e}). {}",
            libclang::help(libclang::Os::current())
        );
        FAILED.get_or_init(|| e).clone()
    })?;
    let path = atlas_clang_ext::AtlasClangExt::loaded_library_path()
        .or_else(libclang::resolved_library_path)
        .map(|p| p.display().to_string());
    let abi = atlas_clang_ext::AtlasClangExt::from_loaded().map_or(0, |e| e.abi_version());
    let out = f(&clang);
    drop(clang);
    Ok((LibclangInfo { path, abi }, out))
}

/// Whether libclang can be loaded, with what to do when not on this OS ([`libclang::help`]).
pub fn libclang_available() -> Result<(), String> {
    probe_libclang().map(drop)
}

/// libclang's version (`Ubuntu clang version 18.1.3 (1ubuntu1)`), for the parse cache's key.
pub fn libclang_version() -> Result<String, String> {
    let _guard = lock();
    let clang = clang::Clang::new()?;
    let v = clang::get_version();
    drop(clang);
    Ok(v)
}

/// One libclang per process (the clang crate's rule): parsing in this process takes turns.
pub(crate) fn lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// The comment text without its markers (`//`, `///`, `//!`, `/* */`, `/** */`, leading `*`).
pub fn comment_text(raw: &str) -> String {
    let mut lines = Vec::new();
    for l in raw.lines() {
        let mut t = l.trim();
        for p in [
            "///<", "//!<", "///", "//!", "//", "/**<", "/*!<", "/**", "/*!", "/*",
        ] {
            if let Some(r) = t.strip_prefix(p) {
                t = r;
                break;
            }
        }
        if let Some(r) = t.strip_suffix("*/") {
            t = r;
        }
        let t = t.trim();
        let t = t
            .strip_prefix("* ")
            .unwrap_or(if t == "*" { "" } else { t });
        lines.push(t.to_string());
    }
    lines.join("\n").trim().to_string()
}

/// What a function's comment says about it: the text without markers and without a leading
/// `@brief`; none for Doxygen blocks that document something else (`@page`, `@file`, …) and
/// happen to stand right before it.
pub fn doc_comment(raw: &str) -> Option<String> {
    let text = comment_text(raw);
    let first = text.split_whitespace().next().unwrap_or("");
    let block = [
        "page",
        "mainpage",
        "file",
        "defgroup",
        "addtogroup",
        "dir",
        "example",
        "cond",
    ];
    if let Some(cmd) = first.strip_prefix('@').or_else(|| first.strip_prefix('\\'))
        && block.contains(&cmd)
    {
        return None;
    }
    let text = ["@brief", "\\brief"]
        .iter()
        .find_map(|p| text.strip_prefix(p))
        .map_or(text.as_str(), str::trim_start)
        .to_string();
    (!text.is_empty()).then_some(text)
}

/// The text of a definition from `start` to `end` (1-based line, 1-based byte column, end
/// exclusive) with the common indentation removed, like the Rust extractor's.
pub fn cut(text: &str, start: parse::At, end: parse::At) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    cut_lines(&lines, start, end)
}

/// The lines from `start` to `end`, each as (spaces before its text, its text): the first one's
/// text before the start column turns to spaces. None when the file has no such lines.
fn taken_lines<'l>(
    lines: &'l [&'l str],
    start: parse::At,
    end: parse::At,
) -> Option<impl Iterator<Item = (usize, &'l str)> + Clone> {
    let (first, last) = (
        start.line.checked_sub(1)? as usize,
        end.line.checked_sub(1)? as usize,
    );
    if first > last || last >= lines.len() {
        return None;
    }
    let taken = lines[first..=last].iter().enumerate();
    Some(taken.map(move |(i, &l)| {
        let mut l = l;
        if i == last - first {
            let e = (end.col.saturating_sub(1) as usize).min(l.len());
            l = l.get(..e).unwrap_or(l);
        }
        let s = (start.col.saturating_sub(1) as usize).min(l.len());
        match l.get(s..) {
            Some(rest) if i == 0 => (s, rest),
            _ => (0, l),
        }
    }))
}

/// Whether [`cut_lines`] gives a text: some line there is not blank.
fn can_cut(lines: &[&str], start: parse::At, end: parse::At) -> bool {
    taken_lines(lines, start, end).is_some_and(|mut t| t.any(|(_, l)| !l.trim().is_empty()))
}

/// [`cut`] on the file's lines.
fn cut_lines(lines: &[&str], start: parse::At, end: parse::At) -> Option<String> {
    let taken = taken_lines(lines, start, end)?;
    // none when every line is blank: nothing to cut
    let indent = (taken.clone())
        .filter(|(_, l)| !l.trim().is_empty())
        .map(|(pad, l)| pad + l.len() - l.trim_start().len())
        .min()?;
    let size = |(pad, l): (usize, &str)| (pad + l.len()).saturating_sub(indent) + 1;
    let mut code = String::with_capacity(taken.clone().map(size).sum());
    for (k, (pad, l)) in taken.enumerate() {
        if k > 0 {
            code.push('\n');
        }
        if indent <= pad {
            code.extend(std::iter::repeat_n(' ', pad - indent));
            code.push_str(l);
        } else {
            code.push_str(l.get(indent - pad..).unwrap_or_else(|| l.trim_start()));
        }
    }
    code.truncate(code.trim_end().len());
    Some(code)
}

pub struct Built {
    pub atlas: Atlas,
    /// Tcl bridge facts for the built snapshot (the tip for a history build).
    pub tcl: tcl_bridge::ResolvedTclBridge,
    /// Python bridge facts for the built snapshot (the tip for a history build).
    pub py: py_bridge::ResolvedPyBridge,
    pub report: BuildReport,
    /// (step, seconds)
    pub times: Vec<(&'static str, f64)>,
}

pub fn build(o: &Options) -> anyhow::Result<Built> {
    build_with(o, &Extra::default())
}

/// What a build may use besides [`Options`] (C3-1): the parse cache, and the build folder CMake
/// configured when the caller ran the configure (history) and gives its compile commands.
#[derive(Default)]
pub struct Extra<'a> {
    pub no_git: bool,
    pub no_cmake: bool,
    pub collect_coverage: bool,
    /// Writes every error diagnostic of the units to this file as JSON lines, in the units' order,
    /// and one `failed` record for a unit that could not be parsed (`--diagnostics-out`).
    pub diagnostics_out: Option<&'a Path>,
    pub cache: Option<&'a cache::Cache>,
    pub cmake_build: Option<PathBuf>,
    pub snapshot_id: Option<String>,
    pub snapshot_label: Option<String>,
    pub symlinks_keep: Option<bool>,
    pub include_roots: Vec<String>,
    pub path_map: Vec<String>,
    pub overlay: Option<PathBuf>,
    pub clang_resource_dir: Option<PathBuf>,
    /// Skip second-pass Clang LLVM IR (`mono_ir`) compilation (`--no-ir`).
    pub no_ir: bool,
    /// Leave the function bodies out of the data (`--no-code`): each one is dropped once its hash,
    /// `signature` and `metrics` are taken, before the edges are worked out. The caller marks the
    /// data (`Atlas.no_code`).
    pub no_code: bool,
    /// Opt-in macro-isolated cluster PCH for faster cold C/C++ indexing (`--fast-pch`).
    pub fast_pch: bool,
    /// Optional cache-warming shard `(k, n)` where `0 <= k < n`: parses only the units
    /// `shard_by` gives shard `k` into `cache` and returns an empty atlas without running
    /// `assemble` (B4).
    pub shard: Option<(usize, usize)>,
    /// How `shard` picks its units (`--shard-by`, M3-D).
    pub shard_by: ShardBy,
    /// Builds the persistent PCHs a build of all the units would beside `cache` and returns an
    /// empty atlas without parsing the units (`--pch-warm`, M3-D). A shard of the same cache plans
    /// its PCHs over all the units too, so it takes these and builds none of them again.
    pub pch_warm: bool,
    /// Keep in `cache`, and read from it, the results of units with a missing `#include` or a
    /// failed parse too (`--cache-errors`).
    pub cache_errors: bool,
    /// The memory in bytes the build and its worker processes should stay within (`--max-rss`,
    /// Linux).
    pub max_rss: Option<u64>,
    /// Previous TU cost profile JSON paths (`--cost-profile`, repeatable).
    pub cost_profiles: Vec<PathBuf>,
    /// Write measured/estimated per-TU cost profile JSON to this path (`--cost-profile-out`).
    pub cost_profile_out: Option<PathBuf>,
    /// Shared-filesystem dynamic work queue directory (`--shard-queue`, requires `--cache-dir`).
    pub shard_queue: Option<PathBuf>,
    /// Offline recovery for `--shard-queue`: reclaim incomplete claims and unpublished lock files.
    pub reclaim_claims: bool,
    /// Write contiguous shard partial-gather (`SG01`) to this path (`--shard-gather-out`).
    pub shard_gather_out: Option<PathBuf>,
    /// Merge pre-gathered `SG01` shard files or directories (`--merge-shards`).
    pub merge_shards: Vec<PathBuf>,
    /// Live JSONL progress event sink (`--progress-jsonl`).
    pub progress: Option<&'a progress::ProgressSink>,
}

/// Per-TU measured timing collected during parse/cache execution (global TU index side-channel).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitCostRecord {
    pub parse_ms: Option<u64>,
    pub cache_hit: bool,
    pub def_count: Option<u32>,
}

/// How a shard of `--shard K/N` picks its units (`--shard-by`, M3-D).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ShardBy {
    /// unit `i` goes to shard `i % N`
    #[default]
    Mod,
    /// the units the same targets compile go together: the largest groups first, each to the
    /// shard with the fewest units, a group larger than a shard's share cut into runs of units
    Group,
    /// deterministic LPT cost-balanced assignment from immutable CDB + `--cost-profile`
    Cost,
    /// deterministic contiguous cost-balanced Painter's Partition intervals `[lo..hi)`
    Block,
}

/// [`build()`] with a parse cache: units whose result is in the cache are not parsed. The data is
/// the same.
pub fn build_with(o: &Options, extra: &Extra) -> anyhow::Result<Built> {
    let mut timings = Vec::new();
    let t = Instant::now();
    let inputs = build::Inputs::select(o, extra)?;
    phase(&mut timings, "compdb", t.elapsed());
    if let (Some(dir), Some(cache)) = (extra.shard_queue.as_deref(), extra.cache) {
        return inputs.queue(
            o,
            (dir, extra.reclaim_claims),
            cache,
            extra.diagnostics_out,
            extra.progress,
            timings,
        );
    }
    if let (Some((k, n)), Some(cache)) = (extra.shard, extra.cache) {
        if let Some(gather_out) = extra.shard_gather_out.as_deref() {
            return inputs.warm_gather(o, (k, n), extra, cache, gather_out, timings);
        }
        return inputs.warm(
            o,
            (k, n, extra.shard_by),
            cache,
            extra.diagnostics_out,
            extra.progress,
            timings,
        );
    }
    if let (true, Some(cache)) = (extra.pch_warm, extra.cache) {
        return inputs.pch_warm(o, cache, extra.progress, timings);
    }
    inputs.finish(o, extra, t, timings)
}
