use crate::parse::Sites;
use crate::{Built, cache, cli, http, indirect, parse, tests_api};
use anyhow::Context;
use atlas_model::fx::FxHashMap;
use atlas_model::fx::FxIndexMap;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

/// One timed build phase in [`BuildReport::timings`] (B4).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhaseTiming {
    pub phase: String,
    pub wall_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_rss_bytes: Option<u64>,
}

/// Numbers about the result, for judging its quality (BUILD-GUIDE 2.8).
/// A translation unit whose IR emission was skipped or failed (A6).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IrSkipped {
    pub unit: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitCoverage {
    pub unit: String,
    pub includes: Vec<IncludePath>,
    pub status: String,
}

/// An included file as the report writes it, one text shared by the units that include it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct IncludePath(Arc<str>);

impl PartialEq<str> for IncludePath {
    fn eq(&self, other: &str) -> bool {
        *self.0 == *other
    }
}

impl Serialize for IncludePath {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for IncludePath {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d).map(|s| Self(s.into()))
    }
}

/// What tells the project's headers, which a unit's coverage lists, from the system's and the
/// compiler's, which it leaves out: they are most of what a unit reads, the same in every unit.
#[derive(Debug, Default, Clone, PartialEq)]
pub(super) struct CoverageScope {
    root: PathBuf,
    include_roots: Vec<PathBuf>,
    /// as given, and without symlinks: stored results name files the second way
    resource_dirs: Vec<PathBuf>,
}

impl CoverageScope {
    pub(super) fn of(scope: &parse::Scope) -> Self {
        let given = scope.clang_resource_dir.iter();
        Self {
            root: scope.root.clone(),
            include_roots: scope.include_roots.iter().map(|(_, d)| d.clone()).collect(),
            resource_dirs: (given.flat_map(|d| [d.clone(), crate::paths::canonical(d)])).collect(),
        }
    }

    /// Whether `path`, outside the root, is a system or compiler header.
    fn is_system(&self, path: &Path) -> bool {
        const DIRS: [&str; 9] = [
            "/usr/include/",
            "/usr/local/include/",
            "/usr/lib/",
            "/usr/lib64/",
            "/lib/",
            "/lib64/",
            "/Library/Developer/",
            "/Applications/Xcode.app/",
            "/System/Library/",
        ];
        let within = |dirs: &[PathBuf]| dirs.iter().any(|d| crate::paths::within(path, d));
        if within(&self.include_roots) {
            return false;
        }
        let shown = crate::paths::normalize(&crate::paths::lexical(path).to_string_lossy());
        if crate::paths::is_windows(&shown) {
            let shown = shown.to_lowercase();
            // C:/Program Files (x86)/Windows Kits/…
            let mut parts = shown.split('/').skip(1);
            if parts.next().is_some_and(|p| p.starts_with("program files"))
                && matches!(
                    parts.next(),
                    Some("windows kits" | "microsoft visual studio")
                )
            {
                return true;
            }
        }
        // the resource folder libclang finds by itself: …/lib/clang/<version>/include/…
        let parts: Vec<&str> = shown.split('/').collect();
        let is_clangs = parts.windows(4).any(|p| {
            p[0].starts_with("lib")
                && p[1] == "clang"
                && p[2].starts_with(|c: char| c.is_ascii_digit())
                && p[3] == "include"
        });
        is_clangs || DIRS.iter().any(|d| shown.starts_with(d)) || within(&self.resource_dirs)
    }
}

/// The include paths made so far under one scope, by their exact spelling (`Path`s that compare
/// equal can be written differently): none for a header left out.
#[derive(Default)]
struct IncludePaths {
    scope: CoverageScope,
    by_path: FxHashMap<OsString, Option<IncludePath>>,
}

impl IncludePaths {
    fn get(&mut self, path: &Path) -> Option<IncludePath> {
        if let Some(p) = self.by_path.get(path.as_os_str()) {
            return p.clone();
        }
        let shown = match crate::paths::relative_to(&self.scope.root, path) {
            Some(rel) => Some(rel),
            None if self.scope.is_system(path) => None,
            None => Some(crate::paths::normalize(&path.to_string_lossy())),
        };
        let shown = shown.map(|s| IncludePath(s.into()));
        self.by_path.insert(path.into(), shown.clone());
        shown
    }
}

thread_local! {
    /// Units are gathered on a few threads, most of them including the same headers.
    static INCLUDE_PATHS: RefCell<IncludePaths> = RefCell::default();
}

impl UnitCoverage {
    pub(super) fn new(
        scope: &CoverageScope,
        file: &str,
        includes: &[PathBuf],
        failed: bool,
        error: bool,
    ) -> Self {
        let unit = crate::paths::relative_to(&scope.root, Path::new(file))
            .unwrap_or_else(|| crate::paths::normalize(file));
        let mut includes: Vec<_> = INCLUDE_PATHS.with_borrow_mut(|paths| {
            if paths.scope != *scope {
                *paths = IncludePaths {
                    scope: scope.clone(),
                    ..IncludePaths::default()
                };
            }
            (includes.iter().filter_map(|p| paths.get(p)))
                .filter(|p| *p != *unit)
                .collect()
        });
        includes.sort_unstable();
        includes.dedup();
        Self {
            unit,
            includes,
            status: if failed {
                "failed"
            } else if error {
                "error"
            } else {
                "ok"
            }
            .into(),
        }
    }
}

/// `--diagnostics-out`: every error diagnostic of the units, in their order, one JSON object a line.
/// Written to the file as the units come or, for a run gathered beside others, held to be appended
/// to those before it.
#[derive(Default)]
pub(super) struct Diagnostics {
    file: Option<BufWriter<File>>,
    /// lines not in `file` yet
    pub(super) lines: Vec<u8>,
    /// the first failed write: nothing is written after it
    error: Option<io::Error>,
}

impl Diagnostics {
    pub(super) fn create(path: &Path) -> io::Result<Self> {
        Ok(Self {
            file: Some(BufWriter::new(File::create(path)?)),
            ..Self::default()
        })
    }

    /// The next unit's diagnostics, or that it `failed`.
    pub(super) fn unit(&mut self, unit: &str, failed: Option<&str>, found: &[parse::DiagRecord]) {
        #[derive(Serialize)]
        struct Line<'a> {
            unit: &'a str,
            #[serde(flatten)]
            record: &'a parse::DiagRecord,
        }
        let failed = failed.map(|why| parse::DiagRecord {
            file: unit.into(),
            severity: "failed".into(),
            category: "parse_failed".into(),
            message: why.into(),
            ..Default::default()
        });
        for record in found.iter().chain(&failed) {
            serde_json::to_writer(&mut self.lines, &Line { unit, record })
                .expect("strings and numbers");
            self.lines.push(b'\n');
        }
        self.write();
    }

    /// Those of units gathered in another process, their finished `lines`.
    pub(super) fn from_bytes(lines: Vec<u8>) -> Self {
        Self {
            lines,
            ..Self::default()
        }
    }

    /// The lines of the units after these.
    pub(super) fn append(&mut self, mut next: Self) {
        self.lines.append(&mut next.lines);
        self.write();
    }

    fn write(&mut self) {
        if let Some(file) = &mut self.file {
            if self.error.is_none() {
                self.error = file.write_all(&self.lines).err();
            }
            self.lines.clear();
        }
    }

    /// Ends the file; lines held without one are written to `path`.
    pub(super) fn finish(self, path: &Path) -> anyhow::Result<()> {
        let done = match (self.error, self.file) {
            (Some(e), _) => Err(e),
            (None, Some(mut file)) => file.flush(),
            (None, None) => std::fs::write(path, self.lines),
        };
        done.with_context(|| format!("진단 출력 {} 쓰기 실패", path.display()))
    }
}

/// What a gather counts in [`BuildReport`] (`gather::merge_report`), as a shard's file keeps it.
#[derive(Serialize, Deserialize)]
pub(super) struct ShardReport {
    pub(super) unit_coverage: Vec<UnitCoverage>,
    failed_units: Vec<String>,
    units_with_errors: usize,
    errors: Vec<String>,
    error_categories: parse::ErrorCategories,
    refs_op_unknown: usize,
}

impl From<BuildReport> for ShardReport {
    fn from(r: BuildReport) -> Self {
        Self {
            unit_coverage: r.unit_coverage,
            failed_units: r.failed_units,
            units_with_errors: r.units_with_errors,
            errors: r.errors,
            error_categories: r.error_categories,
            refs_op_unknown: r.refs_op_unknown,
        }
    }
}

impl From<ShardReport> for BuildReport {
    fn from(r: ShardReport) -> Self {
        Self {
            unit_coverage: r.unit_coverage,
            failed_units: r.failed_units,
            units_with_errors: r.units_with_errors,
            errors: r.errors,
            error_categories: r.error_categories,
            refs_op_unknown: r.refs_op_unknown,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PchKindStats {
    pub store_hits: usize,
    pub compiled: usize,
    pub compile_failed: usize,
    pub skipped_low_active: usize,
    pub compile_wall_ms: u64,
    pub total_bytes: u64,
}

impl PchKindStats {
    fn merge_from(&mut self, other: &Self) {
        self.store_hits += other.store_hits;
        self.compiled += other.compiled;
        self.compile_failed += other.compile_failed;
        self.skipped_low_active += other.skipped_low_active;
        self.compile_wall_ms += other.compile_wall_ms;
        self.total_bytes += other.total_bytes;
    }
}

/// One PCH planned for units of the same command, but one not compiled as too few units needed it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PchGroupStat {
    pub group_id: String,
    /// `prefix`, `cluster`, `chained_cluster` or `system`
    pub kind: String,
    /// units it was planned for
    pub unit_count: usize,
    /// units whose kept parse read it, itself or under a chained one
    pub consumed_tus: usize,
    pub build_wall_ms: u64,
    pub pch_bytes: u64,
    /// `store_hit`, `compiled` or `failed`
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
    /// compiled now, for one unit or none, or for more parses again without it than with it
    pub inefficient: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PchStats {
    /// groups of units with the same command: all, those with a unit to parse, those of one unit
    pub groups_total: usize,
    pub groups_active: usize,
    pub groups_singleton: usize,
    /// of `groups`, the PCHs there, those that failed, and those there that no unit's parse read
    pub groups_succeeded: usize,
    pub groups_failed: usize,
    pub groups_unused: usize,
    pub prefix: PchKindStats,
    pub cluster: PchKindStats,
    pub chained_cluster: PchKindStats,
    pub system: PchKindStats,
    pub units_with_pch: usize,
    pub units_without_pch: usize,
    pub retries_failed: usize,
    pub retries_speculative: usize,
    pub manifests_invalidated: usize,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub fallback_reasons: std::collections::BTreeMap<String, usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<PchGroupStat>,
}

impl PchStats {
    /// Accumulates another parse batch's PCH telemetry into `self` (used across dynamic queue
    /// batches and shard regather runs).
    pub(crate) fn merge_from(&mut self, other: Self) {
        self.groups_total = self.groups_total.max(other.groups_total);
        self.groups_active = self.groups_active.max(other.groups_active);
        self.groups_singleton = self.groups_singleton.max(other.groups_singleton);
        self.groups_succeeded += other.groups_succeeded;
        self.groups_failed += other.groups_failed;
        self.groups_unused += other.groups_unused;
        self.prefix.merge_from(&other.prefix);
        self.cluster.merge_from(&other.cluster);
        self.chained_cluster.merge_from(&other.chained_cluster);
        self.system.merge_from(&other.system);
        self.units_with_pch += other.units_with_pch;
        self.units_without_pch += other.units_without_pch;
        self.retries_failed += other.retries_failed;
        self.retries_speculative += other.retries_speculative;
        self.manifests_invalidated += other.manifests_invalidated;
        for (reason, count) in other.fallback_reasons {
            *self.fallback_reasons.entry(reason).or_default() += count;
        }
        self.groups.extend(other.groups);
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_version: Option<String>,
    /// Command count before merging language bridges, when different.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpp_commands: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_input: Option<atlas_common::source_input::SourceInput>,
    /// `cpp`, or `c` when every translation unit is C
    pub lang: String,
    /// the compile commands file read
    pub compile_commands: String,
    /// the build folder CMake configured, when it did
    pub cmake_build_dir: Option<String>,
    /// `cmake` (File API of the build folder), `cmake-configure` (File API of a configure-only
    /// run into a temporary folder, for compile commands made outside; C3-2) or `folders` (top
    /// folders)
    pub targets_from: String,
    /// why the targets are the top folders although the repository is a CMake project
    #[serde(skip_serializing_if = "Option::is_none")]
    pub targets_note: Option<String>,
    pub targets: usize,
    pub translation_units: usize,
    /// compile commands of files outside the repository or excluded, not parsed
    pub skipped_units: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unit_coverage: Vec<UnitCoverage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_unit_files: Vec<String>,
    /// processes that parsed
    pub jobs: usize,
    /// units libclang could not parse at all
    pub failed_units: Vec<String>,
    /// units with error diagnostics (their functions are still read)
    pub units_with_errors: usize,
    pub units_with_ir: usize,
    /// Units eligible for IR emission (succeeded, failed, or skipped due to errors).
    pub ir_eligible_units: usize,
    /// Units skipped from IR emission because of AST errors or missing includes.
    pub ir_skipped_for_errors: usize,
    /// Distinct selected targets with a successful IR unit.
    pub targets_collected: usize,
    /// Uncapped count of units whose IR emission failed.
    pub ir_error_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ir_errors: Vec<String>,
    /// Units whose IR emission was skipped due to errors (capped at 50).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ir_skipped: Vec<IrSkipped>,
    /// Every eligible unit succeeded (including a clean build with no eligible units).
    /// AST failures or errors leave eligibility unknown and make this false.
    pub ir_complete: bool,
    /// Error/fatal diagnostics broken down by category (A6).
    #[serde(skip_serializing_if = "parse::ErrorCategories::is_empty")]
    pub error_categories: parse::ErrorCategories,
    /// the first error messages, `unit: file:line: message`
    pub errors: Vec<String>,
    /// files with at least one function
    pub files: usize,
    pub functions: usize,
    /// functions from templates (function templates, members of class templates)
    pub template_functions: usize,
    pub edges: IndexMap<String, usize>,
    pub inferred_edges: usize,
    /// `inferred_edges` over all edges, to 4 decimals
    pub inferred_edge_ratio: f64,
    pub call_sites: CallSites,
    /// `call_sites.unresolved` over `call_sites.total`, to 4 decimals
    pub unresolved_call_ratio: f64,
    /// where the unresolved calls are: `file:line name` (the first 200)
    pub unresolved_call_sites: Vec<String>,
    pub commands: usize,
    pub summary_missing: usize,
    pub hub_threshold: u64,
    pub hubs: Vec<String>,
    /// commands in atlas.toml whose root function does not exist
    pub config_missing_roots: Vec<String>,
    /// functions no command reaches
    pub unreached: usize,
    /// entry points the adapters found (C2-3 CLI, C2-4 HTTP and gRPC), with Rust's names
    pub adapters: Adapters,
    /// tests, FFI API and signal handlers (C2-2)
    pub tests_api: tests_api::Report,
    /// indirect edges (C2-1)
    pub indirect: indirect::Report,
    /// what the parse cache did (C3-1); none without a cache
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache: Option<cache::Stats>,
    /// PCH planning, reuse, fallback, and consumer ROI telemetry; none when PCH did not run
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pch: Option<PchStats>,
    /// Operator expressions whose read/write classification remained unresolved in macros (C1).
    #[serde(skip_serializing_if = "is_zero_usize")]
    pub refs_op_unknown: usize,
    /// Per-phase wall clock timings (and Linux VmHWM RSS when available) (B4).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub timings: Vec<PhaseTiming>,
    /// Main process peak resident memory in bytes (Linux `/proc/self/status` `VmHWM`) (B4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_rss_bytes: Option<u64>,
    /// Max worker process peak resident memory in bytes (Linux `/proc/self/status` `VmHWM`) (B4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_peak_rss_bytes: Option<u64>,
    /// Loaded `libclang` shared library path used for this build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub libclang_path: Option<String>,
    /// Reported `atlas_clang_abi_version()` (`0` for standard host `libclang`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub libclang_abi: Option<u32>,
}

impl Default for BuildReport {
    fn default() -> Self {
        Self {
            tool_version: Some(env!("CARGO_PKG_VERSION").into()),
            cpp_commands: None,
            source_input: Default::default(),
            lang: Default::default(),
            compile_commands: Default::default(),
            cmake_build_dir: Default::default(),
            targets_from: Default::default(),
            targets_note: Default::default(),
            targets: Default::default(),
            translation_units: Default::default(),
            skipped_units: Default::default(),
            unit_coverage: Default::default(),
            skipped_unit_files: Default::default(),
            jobs: Default::default(),
            failed_units: Default::default(),
            units_with_errors: Default::default(),
            units_with_ir: Default::default(),
            ir_eligible_units: Default::default(),
            ir_skipped_for_errors: Default::default(),
            targets_collected: Default::default(),
            ir_error_count: Default::default(),
            ir_errors: Default::default(),
            ir_skipped: Default::default(),
            ir_complete: Default::default(),
            error_categories: Default::default(),
            errors: Default::default(),
            files: Default::default(),
            functions: Default::default(),
            template_functions: Default::default(),
            edges: Default::default(),
            inferred_edges: Default::default(),
            inferred_edge_ratio: Default::default(),
            call_sites: Default::default(),
            unresolved_call_ratio: Default::default(),
            unresolved_call_sites: Default::default(),
            commands: Default::default(),
            summary_missing: Default::default(),
            hub_threshold: Default::default(),
            hubs: Default::default(),
            config_missing_roots: Default::default(),
            unreached: Default::default(),
            adapters: Default::default(),
            tests_api: Default::default(),
            indirect: Default::default(),
            cache: Default::default(),
            pch: Default::default(),
            refs_op_unknown: Default::default(),
            timings: Default::default(),
            peak_rss_bytes: Default::default(),
            worker_peak_rss_bytes: Default::default(),
            libclang_path: Default::default(),
            libclang_abi: Default::default(),
        }
    }
}

pub(crate) fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

/// The report's adapter part, with the field names of the Rust report's `adapters`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Adapters {
    /// HTTP routes (C2-4)
    pub routes: usize,
    /// gRPC service methods (C2-4)
    pub rpcs: usize,
    /// CLI commands (C2-3)
    pub subcommands: usize,
    /// HTTP requests whose path matched no route, gRPC calls that matched no service method
    pub unmatched_requests: Vec<String>,
    /// routes and CLI branches handled by code written in place rather than a function
    pub inline_handlers: Vec<String>,
    /// commands that got the same id: the id and where each is registered. All are kept
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub command_collisions: Vec<String>,
}

impl Adapters {
    pub(super) fn add_http(&mut self, r: http::AdapterReport) {
        self.routes += r.routes;
        self.rpcs += r.rpcs;
        self.unmatched_requests.extend(r.unmatched_requests);
        self.inline_handlers.extend(r.inline_handlers);
        self.command_collisions.extend(r.command_collisions);
    }

    pub(super) fn add_cli(&mut self, r: cli::Adapters) {
        self.subcommands += r.subcommands;
        self.inline_handlers.extend(r.inline_handlers);
        self.command_collisions.extend(r.command_collisions);
    }
}

/// Call expressions in the graph's functions (each translation unit's, summed: a function in a
/// header counts once per unit that includes it).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CallSites {
    pub total: usize,
    pub repo: usize,
    pub external: usize,
    pub indirect: usize,
    pub dependent: usize,
    pub unresolved: usize,
    pub copies: usize,
    /// conversions and builtin operators written as calls in templates (`char(c)`, `T(x)`,
    /// `p != nullptr`), no function (C3-2)
    pub conversions: usize,
    /// of `unresolved`: member calls on an object of a template parameter's type (C3-2)
    pub unresolved_type_param: usize,
}

pub(super) const UNRESOLVED_KEPT: usize = 200;
pub(super) const ERRORS_KEPT: usize = 20;

pub(super) fn ratio(part: usize, whole: usize) -> f64 {
    if whole == 0 {
        return 0.0;
    }
    ((part as f64) / (whole as f64) * 10_000.0).round() / 10_000.0
}

/// Section times of one step on stderr when `ATLAS_CPP_PROFILE` is set (C3-3).
pub struct Laps {
    on: Option<(Instant, String)>,
}

impl Laps {
    pub fn new(what: &str) -> Self {
        Self {
            on: std::env::var_os("ATLAS_CPP_PROFILE").map(|_| (Instant::now(), what.to_string())),
        }
    }

    pub fn lap(&mut self, section: &str) {
        if let Some((t, what)) = &mut self.on {
            eprintln!("profile {what} {section}={:.4}", t.elapsed().as_secs_f64());
            *t = Instant::now();
        }
    }
}

/// The peak resident memory (`VmHWM`, in kB) in the text of Linux's `/proc/self/status`, in
/// bytes (B4).
pub fn parse_proc_status_vmhwm(text: &str) -> Option<u64> {
    proc_status_bytes(text, "VmHWM:")
}

/// The memory of `field` in the text of a `/proc/<pid>/status`, in bytes.
fn proc_status_bytes(text: &str, field: &str) -> Option<u64> {
    let rest = text.lines().find_map(|l| l.strip_prefix(field))?;
    let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
    Some(kb.saturating_mul(1024))
}

/// This process's peak resident memory in bytes; none where there is no `/proc/self/status`.
pub(crate) fn current_peak_rss_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        parse_proc_status_vmhwm(&std::fs::read_to_string("/proc/self/status").ok()?)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// The resident memory in bytes of process `pid`, this one without; none where there is no
/// `/proc/<pid>/status`.
pub(crate) fn current_rss_bytes(pid: Option<u32>) -> Option<u64> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let pid = pid.map_or_else(|| "self".into(), |p| p.to_string());
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    proc_status_bytes(&status, "VmRSS:")
}

/// One more entry of [`BuildReport::timings`]: a phase that took `wall`, and the peak memory now.
pub(super) fn phase(timings: &mut Vec<PhaseTiming>, name: &str, wall: std::time::Duration) {
    timings.push(PhaseTiming {
        phase: name.into(),
        wall_ms: u64::try_from(wall.as_millis()).unwrap_or(u64::MAX),
        peak_rss_bytes: current_peak_rss_bytes(),
    });
}

/// The call-site counts and the first unresolved places in the report; the calls at a place
/// whose line the compiled IR resolved to a repository function (`recovered`) count as
/// dependent, and the place is not listed.
pub(super) fn report_sites(
    report: &mut BuildReport,
    sites: &Sites,
    unresolved_at: FxIndexMap<String, usize>,
    recovered: &HashSet<(&str, u32)>,
) {
    let resolved: usize = unresolved_at
        .iter()
        .filter(|(u, _)| label_at(u).is_some_and(|at| recovered.contains(&at)))
        .map(|(_, n)| n)
        .sum();
    let unresolved = sites.unresolved.saturating_sub(resolved);
    report.call_sites = CallSites {
        total: sites.total,
        repo: sites.repo,
        external: sites.external,
        indirect: sites.indirect,
        dependent: sites.dependent + (sites.unresolved - unresolved),
        unresolved,
        copies: sites.copies,
        conversions: sites.conversions,
        unresolved_type_param: sites.type_param,
    };
    report.unresolved_call_ratio = ratio(unresolved, sites.total);
    report.unresolved_call_sites = unresolved_at
        .into_keys()
        .filter(|u| label_at(u).is_none_or(|at| !recovered.contains(&at)))
        .take(UNRESOLVED_KEPT)
        .collect();
}

/// The `file:line` an unresolved place's `file:line name` starts with.
pub(super) fn label_at(label: &str) -> Option<(&str, u32)> {
    label.match_indices(' ').find_map(|(i, _)| {
        let (file, line) = label[..i].rsplit_once(':')?;
        Some((file, line.parse().ok()?))
    })
}

/// The libclang the build loaded, with a warning when a host libclang stood in for the one
/// shipped beside the executable (`bundled`); nothing when the build did not record it.
fn backend(r: &BuildReport, bundled: impl FnOnce() -> Option<std::path::PathBuf>) -> String {
    let (Some(path), Some(abi)) = (&r.libclang_path, r.libclang_abi) else {
        return String::new();
    };
    if abi > 0 {
        return format!("libclang: libatlas_clang ABI v{abi} ({path})\n");
    }
    let mut s = format!("libclang: host libclang (2-pass IR) ({path})\n");
    if let Some(dir) = bundled() {
        s.push_str(&format!(
            "WARN  LIBCLANG_PATH의 libclang이 함께 배포된 libatlas_clang({})을 대신함\n",
            dir.display()
        ));
    }
    s
}

/// What the PCHs did, in a line, and in another what did not pay off.
pub fn pch_text(p: &PchStats) -> String {
    let kinds = [&p.prefix, &p.cluster, &p.chained_cluster, &p.system];
    let sum = |of: fn(&PchKindStats) -> usize| kinds.iter().map(|k| of(k)).sum::<usize>();
    let wall: u64 = kinds.iter().map(|k| k.compile_wall_ms).sum();
    let mut s = format!(
        "PCH: 재사용 {}, 새로 컴파일 {} ({:.1}초), 실패 {}, PCH로 파싱한 번역 단위 {}/{}\n",
        sum(|k| k.store_hits),
        sum(|k| k.compiled),
        wall as f64 / 1000.0,
        p.groups_failed,
        p.units_with_pch,
        p.units_with_pch + p.units_without_pch
    );
    let inefficient = p.groups.iter().filter(|g| g.inefficient).count();
    if inefficient + p.groups_unused > 0 || !p.fallback_reasons.is_empty() {
        let why = p.fallback_reasons.iter().map(|(k, n)| format!("{k} {n}"));
        s.push_str(&format!(
            "PCH 효과 낮음 {inefficient}, 쓰이지 않음 {} [{}]\n",
            p.groups_unused,
            why.collect::<Vec<_>>().join(", ")
        ));
    }
    s
}

/// The report as lines for people.
pub fn text(b: &Built) -> String {
    let r = &b.report;
    let edges: Vec<String> = r.edges.iter().map(|(k, v)| format!("{k} {v}")).collect();
    let c = &r.call_sites;
    let mut s = format!(
        "{} 번역 단위 {} (건너뜀 {}, 프로세스 {}), 타깃 {} ({}), 컴파일 명령 {}\n",
        if r.lang == "c" { "C" } else { "C/C++" },
        r.translation_units,
        r.skipped_units,
        r.jobs,
        r.targets,
        match r.targets_from.as_str() {
            "cmake" => "CMake File API",
            "cmake-configure" => "CMake File API, 임시 폴더 configure",
            _ => "맨 위 폴더",
        },
        r.compile_commands
    );
    s.push_str(&backend(r, crate::libclang::find_bundled_dir));
    if r.units_with_ir > 0 || !r.ir_complete {
        s.push_str(&format!(
            "IR 번역 단위 {}/{}, 오류 건너뜀 {}, 타깃 {}, 수집 완료 {}\n",
            r.units_with_ir,
            r.ir_eligible_units,
            r.ir_skipped_for_errors,
            r.targets_collected,
            r.ir_complete
        ));
        if let Some(err) = r.ir_errors.first() {
            s.push_str(&format!("{err}\n"));
        }
    }
    if let Some(note) = &r.targets_note {
        s.push_str(&format!("타깃: {note}\n"));
    }
    if let Some(input) = &r.source_input {
        s.push_str(&format!("{input}\n"));
    }
    s.push_str(&format!(
        "파일 {}, 함수 {} (템플릿 {}), 엣지 {} (추론 {}), 커맨드 {}\n",
        r.files,
        r.functions,
        r.template_functions,
        if edges.is_empty() {
            "0".into()
        } else {
            edges.join(", ")
        },
        r.inferred_edges,
        r.commands
    ));
    s.push_str(&format!(
        "호출 지점 {}: 저장소 {}, 바깥 {}, 포인터와 람다 {}, 템플릿 의존 {}, 못 찾음 {}, 복사와 이동 생성자 {}\n",
        c.total, c.repo, c.external, c.indirect, c.dependent, c.unresolved, c.copies
    ));
    s.push_str(&format!(
        "요약 없음 {}, 공통 유틸 {} (호출 지점 {} 이상), 커맨드에서 닿지 않는 함수 {}\n",
        r.summary_missing,
        r.hubs.len(),
        r.hub_threshold,
        r.unreached
    ));
    if !r.failed_units.is_empty() {
        let failed = r.failed_units.len();
        let total = r.translation_units;
        let pct = failed as f64 * 100.0 / total as f64;
        s.push_str(&format!(
            "파싱하지 못한 번역 단위 {failed}/{total} ({pct:.1}%): {}",
            r.failed_units[..failed.min(5)].join("; ")
        ));
        if failed > 5 {
            s.push_str(&format!(" … 외 {}건 (--report 참조)", failed - 5));
        }
        s.push('\n');
    }
    if r.units_with_errors > 0 {
        let cats = &r.error_categories;
        let cat_note = if !cats.is_empty() {
            format!(
                " [헤더 없음 {}, 미선언 {}, 기타 {}]",
                cats.missing_header, cats.undeclared, cats.other
            )
        } else {
            String::new()
        };
        s.push_str(&format!(
            "오류가 난 번역 단위 {}{cat_note} (함수는 읽음). 처음 것: {}\n",
            r.units_with_errors,
            r.errors.first().map_or("", String::as_str)
        ));
    }
    if !r.config_missing_roots.is_empty() {
        s.push_str(&format!(
            "atlas.toml 커맨드 중 시작 함수가 없어 뺀 것: {}\n",
            r.config_missing_roots.join(", ")
        ));
    }
    if let Some(c) = &r.cache {
        s.push_str(&format!(
            "파싱 캐시: 캐시에서 {}, 새로 파싱 {} (저장 {}, 저장하지 않음 {})\n",
            c.hits, c.parsed, c.stored, c.not_stored
        ));
    }
    if let Some(p) = &r.pch {
        s.push_str(&pch_text(p));
    }
    let times: Vec<String> = b
        .times
        .iter()
        .map(|(k, v)| format!("{k} {v:.1}초"))
        .collect();
    s.push_str(&times.join(", "));
    s.push('\n');
    s
}

#[cfg(test)]
mod tests {
    use super::{
        BuildReport, CoverageScope, PchGroupStat, PchKindStats, PchStats, UnitCoverage, backend,
        pch_text,
    };
    use std::path::PathBuf;

    #[test]
    fn unit_coverage_writes_each_root_its_own_include_paths() {
        let includes = ["/r/b.h", "/r/a/../a.h", "/r/u.cc", "/r/b.h"].map(PathBuf::from);
        for (root, want) in [
            (
                "/r",
                r#"{"unit":"u.cc","includes":["a.h","b.h"],"status":"ok"}"#,
            ),
            (
                "/",
                r#"{"unit":"r/u.cc","includes":["r/a.h","r/b.h"],"status":"ok"}"#,
            ),
        ] {
            let scope = CoverageScope {
                root: root.into(),
                ..CoverageScope::default()
            };
            let got = UnitCoverage::new(&scope, "/r/u.cc", &includes, false, false);
            assert_eq!(serde_json::to_string(&got).unwrap(), want);
        }
    }

    #[test]
    fn unit_coverage_leaves_out_only_system_and_compiler_headers() {
        let scope = CoverageScope {
            root: "/usr/include/repo".into(),
            include_roots: vec!["/usr/lib/sdk".into()],
            resource_dirs: vec!["/opt/headers".into()],
        };
        let kept = [
            "/usr/include/repo/a.h",
            "/usr/lib/sdk/b.h",
            "/proj/shared/c.h",
            "/usr/share/d.h",
            "/opt/llvm/include/e.h",
            "C:/work/windows kits/f.h",
        ];
        let left_out = [
            "/usr/include/stdio.h",
            "/usr/lib/gcc/x/13/../../../../include/c++/13/vector",
            "/opt/../usr/local/include/g.h",
            "/lib64/h.h",
            "/opt/headers/include/stddef.h",
            "/opt/llvm/lib/clang/21/include/stddef.h",
            "C:/LLVM/lib/clang/21/include/stddef.h",
            "/Library/Developer/CommandLineTools/SDKs/i.h",
            "C:/Program Files (x86)/Windows Kits/10/Include/um/windows.h",
            r"c:\program files\Microsoft Visual Studio\2022\VC\include\vector",
        ];
        let includes: Vec<PathBuf> = kept.iter().chain(&left_out).map(PathBuf::from).collect();
        let got = UnitCoverage::new(&scope, "/usr/include/repo/u.cc", &includes, false, false);
        let mut want = kept.to_vec();
        want[0] = "a.h";
        want.sort_unstable();
        let got: Vec<&str> = got.includes.iter().map(|p| &*p.0).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn the_pch_summary_is_a_line_and_another_when_one_did_not_pay_off() {
        let mut p = PchStats {
            prefix: PchKindStats {
                store_hits: 2,
                ..Default::default()
            },
            system: PchKindStats {
                compiled: 1,
                compile_wall_ms: 1500,
                ..Default::default()
            },
            units_with_pch: 7,
            units_without_pch: 3,
            ..Default::default()
        };
        let line = "PCH: 재사용 2, 새로 컴파일 1 (1.5초), 실패 0, PCH로 파싱한 번역 단위 7/10\n";
        assert_eq!(pch_text(&p), line);
        p.groups = vec![PchGroupStat {
            inefficient: true,
            ..Default::default()
        }];
        p.fallback_reasons = [("consumer_errors".to_string(), 4)].into();
        let second = "PCH 효과 낮음 1, 쓰이지 않음 0 [consumer_errors 4]\n";
        assert_eq!(pch_text(&p), format!("{line}{second}"));
    }

    #[test]
    fn report_names_the_libclang_backend_and_warns_when_libclang_path_overrides_the_bundle() {
        let r = |path: Option<&str>, abi: Option<u32>| BuildReport {
            libclang_path: path.map(Into::into),
            libclang_abi: abi,
            ..BuildReport::default()
        };
        let bundle = || Some(PathBuf::from("bin"));
        assert_eq!(
            backend(&r(Some("bin/libclang.dll"), Some(3)), bundle),
            "libclang: libatlas_clang ABI v3 (bin/libclang.dll)\n"
        );
        assert_eq!(
            backend(&r(Some("/usr/lib/libclang.so"), Some(0)), || None),
            "libclang: host libclang (2-pass IR) (/usr/lib/libclang.so)\n"
        );
        assert_eq!(
            backend(&r(Some("/usr/lib/libclang.so"), Some(0)), bundle),
            "libclang: host libclang (2-pass IR) (/usr/lib/libclang.so)\n\
             WARN  LIBCLANG_PATH의 libclang이 함께 배포된 libatlas_clang(bin)을 대신함\n"
        );
        assert_eq!(backend(&r(None, None), bundle), "");
    }
}
