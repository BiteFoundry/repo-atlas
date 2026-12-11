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
pub mod py_bridge;
mod refs;
mod sfinae;
pub mod tables;
pub mod tcl_bridge;
pub mod tests_api;
mod tpl_inst;
pub mod vendored;
pub mod vfs;

use anyhow::{Context, bail};
use atlas_extract::config::Config;
use atlas_model::schema::{
    Atlas, Base, BaseCommit, CallSite, Command, CompileConfig, Confidence, Crate, Edge,
    EdgeContext, EdgeKind, Function, Hub, Policy, RefIndex, RefSymbol, RefUse, Repo, SnapshotMeta,
};
use indexmap::{IndexMap, IndexSet};
use parse::{Call, Def, FnKind, ImplicitDtor, Scope, Sites, TemplateBinding, Tu, Unit};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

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

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildReport {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_input: Option<atlas_extract::source_input::SourceInput>,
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
}

fn is_zero_usize(v: &usize) -> bool {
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
    fn add_http(&mut self, r: http::AdapterReport) {
        self.routes += r.routes;
        self.rpcs += r.rpcs;
        self.unmatched_requests.extend(r.unmatched_requests);
        self.inline_handlers.extend(r.inline_handlers);
        self.command_collisions.extend(r.command_collisions);
    }
    fn add_cli(&mut self, r: cli::Adapters) {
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

const HUB_MIN: u64 = 5;
const HUB_SHARE: f64 = 0.02;
const UNRESOLVED_KEPT: usize = 200;
const ERRORS_KEPT: usize = 20;

fn ratio(part: usize, whole: usize) -> f64 {
    if whole == 0 {
        return 0.0;
    }
    ((part as f64) / (whole as f64) * 10_000.0).round() / 10_000.0
}

/// The repository record. The one place a `Repo` is made, so the language field of the data
/// (`repo.lang`, C1-3) is one line here once atlas-model has it.
fn repo_record(base: &Repo, config: &Config, lang: &str) -> Repo {
    let mut repo = base.clone();
    repo.lang = Some(lang.into());
    if let Some(n) = &config.repo.name {
        repo.name = n.clone();
    }
    repo.badge = config.repo.badge.clone().or(repo.badge);
    repo.version = config.repo.version.clone().or(repo.version);
    repo
}

fn default_policy() -> Policy {
    Policy {
        full_run_paths: vec![
            r"(^|/)(CMakeLists\.txt|Makefile|meson\.build|configure\.ac|vcpkg\.json|conanfile\.(txt|py))$".into(),
            r"\.cmake$".into(),
            r"\.proto$".into(),
        ],
        full_run_label: Some("CMakeLists.txt, *.cmake, Makefile, meson.build, vcpkg, conan, .proto".into()),
    }
}

/// Whether libclang can be loaded, with what to do when not on this OS ([`libclang::help`]).
/// A failed load is remembered: the clang crate takes no second try in the process (it then says
/// that an instance already exists, which would hide the first reason).
pub fn libclang_available() -> Result<(), String> {
    static FAILED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let _guard = lock();
    if let Some(e) = FAILED.get() {
        return Err(e.clone());
    }
    parse::Parser::new().map(drop).map_err(|e| {
        let e = format!(
            "libclang을 불러오지 못함 ({e}). {}",
            libclang::help(libclang::Os::current())
        );
        FAILED.get_or_init(|| e).clone()
    })
}

/// libclang's version (`Ubuntu clang version 18.1.3 (1ubuntu1)`), for the parse cache's key.
pub fn libclang_version() -> Result<String, String> {
    let _guard = lock();
    let parser = parse::Parser::new()?;
    let v = clang::get_version();
    drop(parser);
    Ok(v)
}

/// One libclang per process (the clang crate's rule): parsing in this process takes turns.
pub(crate) fn lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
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
    let rest = text.lines().find_map(|l| l.strip_prefix("VmHWM:"))?;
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

/// The last line of a worker process that knows its peak memory (Linux), after its results.
#[derive(Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorkerMeta {
    worker_peak_rss_bytes: u64,
}

fn worker_meta_line(line: &str) -> Option<u64> {
    let meta: WorkerMeta = serde_json::from_str(line).ok()?;
    Some(meta.worker_peak_rss_bytes)
}

/// One more entry of [`BuildReport::timings`]: a phase that took `wall`, and the peak memory now.
fn phase(timings: &mut Vec<PhaseTiming>, name: &str, wall: std::time::Duration) {
    timings.push(PhaseTiming {
        phase: name.into(),
        wall_ms: u64::try_from(wall.as_millis()).unwrap_or(u64::MAX),
        peak_rss_bytes: current_peak_rss_bytes(),
    });
}

/// Parses `units` in this process and hands each result to `done` in their order.
fn parse_here(scope: &Scope, units: &[Unit], done: cache::Done) -> anyhow::Result<()> {
    let _guard = lock();
    let parser = parse::Parser::new().map_err(|e| anyhow::anyhow!("libclang: {e}"))?;
    for (i, u) in units.iter().enumerate() {
        done(i, parser.parse(u, scope));
    }
    Ok(())
}

/// The work of one parsing process, a unit at a time (C3-3): the first line of `input` is the
/// [`Scope`] as JSON, every next line a [`Unit`]; for each unit one line with its [`Tu`] goes to
/// `output` as soon as it is parsed. Ends at the end of `input`, where the peak memory is known
/// (Linux) with one last line: `{"workerPeakRssBytes": bytes}` (B4).
pub fn worker_lines(
    input: impl std::io::BufRead,
    mut output: impl std::io::Write,
) -> anyhow::Result<()> {
    let _guard = lock();
    let parser = parse::Parser::new().map_err(|e| anyhow::anyhow!("libclang: {e}"))?;
    // a result is written whole with one write, not in the pieces the JSON writer makes
    let mut buf: Vec<u8> = Vec::new();
    let mut lines = input.lines();
    let scope: Scope = match lines.next() {
        Some(l) => serde_json::from_str(&l.context("작업 읽기")?).context("작업 형식")?,
        None => return Ok(()),
    };
    for line in lines {
        let line = line.context("작업 읽기")?;
        if line.is_empty() {
            continue;
        }
        let unit: Unit = serde_json::from_str(&line).context("작업 형식")?;
        let tu = parser.parse(&unit, &scope);
        buf.clear();
        serde_json::to_writer(&mut buf, &tu)?;
        drop(tu);
        buf.push(b'\n');
        output.write_all(&buf)?;
        output.flush().context("결과 쓰기")?;
    }
    if let Some(worker_peak_rss_bytes) = current_peak_rss_bytes() {
        let meta = WorkerMeta {
            worker_peak_rss_bytes,
        };
        writeln!(output, "{}", serde_json::to_string(&meta)?).context("결과 쓰기")?;
        output.flush().context("결과 쓰기")?;
    }
    Ok(())
}

/// Parses `units` in `jobs` worker processes. The processes take the units from one queue: the 64
/// largest source files first, so that one slow process does not hold up the end (C3-3), then the
/// others in their order, so that few results wait for the ones before them (`InOrder`); a result
/// is read as soon as its unit is parsed and handed to `done` (by the unit's index, in the order
/// the results come) on this thread while the processes go on. Which process parses a unit does
/// not change its result. A unit joins the queue when its PCH is built, or at once (pch.rs).
/// Gives the largest peak memory the worker processes told of (Linux), in bytes.
fn parse_all(
    scope: &Scope,
    units: &[Unit],
    jobs: usize,
    worker: Option<&WorkerCommand>,
    done: cache::Done,
) -> anyhow::Result<Option<u64>> {
    let jobs = jobs.clamp(1, units.len().max(1));
    let Some(start) = worker.filter(|_| jobs > 1) else {
        let pch = pch::prepare(units, scope);
        parse_here(scope, pch.units.as_ref(), &mut |i, mut tu| {
            pch.includes(i, &mut tu.includes);
            done(i, tu);
        })?;
        return Ok(None);
    };
    let size = |u: &Unit| std::fs::metadata(&u.file).map_or(0, |m| m.len());
    let mut order: Vec<usize> = (0..units.len()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(size(&units[i])), i));
    let top = order.len().min(64);
    order[top..].sort_unstable();
    let mut rank = vec![0; units.len()];
    for (r, &i) in order.iter().enumerate() {
        rank[i] = r;
    }
    let queue = std::sync::Mutex::new(Queue {
        ready: std::collections::VecDeque::new(),
        pending_producers: 1,
        stop: false,
    });
    let cv = std::sync::Condvar::new();
    let publish = |lot: &[usize], pch: Option<PchPatch>| {
        let mut lot = lot.to_vec();
        lot.sort_unstable_by_key(|&i| rank[i]);
        let mut q = queue.lock().unwrap();
        q.ready.extend(lot.into_iter().map(|i| (i, pch.clone())));
        cv.notify_all();
    };
    let take = || {
        let mut q = queue.lock().unwrap();
        while !q.stop && q.ready.is_empty() && q.pending_producers > 0 {
            q = cv.wait(q).unwrap();
        }
        if q.stop { None } else { q.ready.pop_front() }
    };
    // results handed on: each unit's comes once
    let mut got = 0;
    let scope_line = serde_json::to_string(scope)?;
    let (queue, cv, take, scope_line) = (&queue, &cv, &take, &scope_line);
    // the threads that talk to the processes decode the results and send them here: `done`
    // (the parse cache's store) runs on this thread, one result at a time, as in a build
    // without processes
    let (tx, rx) = std::sync::mpsc::channel::<(usize, Tu)>();
    let (results, built) = std::thread::scope(|s| {
        let producer = s.spawn(|| {
            let _producing = ProducerGuard(queue, cv);
            pch::build(units, scope, &publish)
        });
        let handles: Vec<_> = (0..jobs)
            .map(|_| {
                let tx = tx.clone();
                let put = move |i: usize, tu: Tu| {
                    // the receiver lives until every thread has ended
                    let _ = tx.send((i, tu));
                };
                s.spawn(move || {
                    let r = run_worker(start, scope_line, units, take, &put);
                    if r.is_err() {
                        queue.lock().unwrap().stop = true;
                        cv.notify_all();
                    }
                    r
                })
            })
            .collect();
        drop(tx);
        for (i, tu) in rx {
            done(i, tu);
            got += 1;
        }
        let results: Vec<anyhow::Result<Option<u64>>> = handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|_| bail!("파싱 스레드가 멈춤")))
            .collect();
        (results, producer.join())
    });
    let mut peak = None;
    for r in results {
        peak = peak.max(r?);
    }
    // owns the PCHs' folder: every process has ended
    let _pch = built.unwrap_or_else(|e| std::panic::resume_unwind(e));
    if got < units.len() {
        bail!("파싱 프로세스의 결과가 모자람");
    }
    Ok(peak)
}

/// A unit's PCH in a worker process: `pch::Pch`, shared by the units it serves.
type PchPatch = std::sync::Arc<pch::Pch>;

/// The units ready for a worker process, with their PCHs, and whether more may come.
struct Queue {
    ready: std::collections::VecDeque<(usize, Option<PchPatch>)>,
    pending_producers: usize,
    stop: bool,
}

/// Ends a producer's part in the queue however it ends, so that no process waits for it.
struct ProducerGuard<'a>(&'a std::sync::Mutex<Queue>, &'a std::sync::Condvar);

impl Drop for ProducerGuard<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().pending_producers -= 1;
        self.1.notify_all();
    }
}

/// One worker process: gives it units from `take` one at a time, each with its PCH if it has one,
/// and hands each result to `put` before it takes the next. Gives the peak memory the process
/// told of when its input ended, if it did.
fn run_worker(
    start: &WorkerCommand,
    scope_line: &str,
    units: &[Unit],
    take: &dyn Fn() -> Option<(usize, Option<PchPatch>)>,
    put: &dyn Fn(usize, Tu),
) -> anyhow::Result<Option<u64>> {
    use std::io::{BufRead, Read, Write};
    let profile = std::env::var_os("ATLAS_CPP_PROFILE").is_some();
    let mut child = start()
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(if profile {
            std::process::Stdio::inherit()
        } else {
            std::process::Stdio::piped()
        })
        .spawn()
        .context("파싱 프로세스 실행 실패")?;
    // the process's messages, kept for when it fails
    let log = child.stderr.take().map(|mut e| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = e.read_to_end(&mut buf);
            buf
        })
    });
    let mut stdin = child.stdin.take().context("stdin")?;
    let mut stdout = std::io::BufReader::new(child.stdout.take().context("stdout")?);
    let mut work = || -> anyhow::Result<()> {
        writeln!(stdin, "{scope_line}").context("작업 쓰기")?;
        let mut line = String::new();
        while let Some((i, patch)) = take() {
            let mut unit = std::borrow::Cow::Borrowed(&units[i]);
            if let Some(pch) = &patch {
                pch::use_pch(&mut unit.to_mut().args, pch);
            }
            writeln!(stdin, "{}", serde_json::to_string(&unit)?).context("작업 쓰기")?;
            stdin.flush().context("작업 쓰기")?;
            line.clear();
            if stdout.read_line(&mut line).context("파싱 프로세스 출력")? == 0 {
                bail!(
                    "파싱 프로세스가 {}의 결과 없이 끝남",
                    units[i].file.display()
                );
            }
            let mut tu: Tu = serde_json::from_str(&line).context("파싱 프로세스 출력 형식")?;
            if let Some((_, _, temp_dir, deps)) = patch.as_deref() {
                pch::apply_includes(temp_dir, deps, &mut tu.includes);
            }
            put(i, tu);
        }
        Ok(())
    };
    let worked = work();
    drop(stdin);
    let mut meta = String::new();
    if worked.is_ok() {
        let _ = stdout.read_line(&mut meta);
    }
    let status = child.wait().context("파싱 프로세스")?;
    let log = log
        .and_then(|h| h.join().ok())
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    if !status.success() || worked.is_err() {
        let tail: Vec<&str> = log.lines().rev().take(10).collect();
        let tail: Vec<&str> = tail.into_iter().rev().collect();
        let why = worked.err().map(|e| format!("{e:#}\n")).unwrap_or_default();
        bail!("파싱 프로세스 실패 ({status})\n{why}{}", tail.join("\n"));
    }
    Ok(worker_meta_line(&meta))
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

/// [`cut`] on the file's lines.
fn cut_lines(lines: &[&str], start: parse::At, end: parse::At) -> Option<String> {
    let (first, last) = (
        start.line.checked_sub(1)? as usize,
        end.line.checked_sub(1)? as usize,
    );
    if first > last || last >= lines.len() {
        return None;
    }
    let mut taken: Vec<String> = Vec::with_capacity(last - first + 1);
    for (i, l) in lines[first..=last].iter().enumerate() {
        let mut l = l.to_string();
        if i == last - first {
            let e = (end.col.saturating_sub(1) as usize).min(l.len());
            if l.is_char_boundary(e) {
                l.truncate(e);
            }
        }
        if i == 0 {
            let s = (start.col.saturating_sub(1) as usize).min(l.len());
            if l.is_char_boundary(s) {
                l = format!("{}{}", " ".repeat(s), &l[s..]);
            }
        }
        taken.push(l);
    }
    let indent = taken
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .unwrap_or(0);
    let code: Vec<&str> = taken
        .iter()
        .map(|l| {
            if l.len() >= indent && l.is_char_boundary(indent) {
                &l[indent..]
            } else {
                l.trim_start()
            }
        })
        .collect();
    let code = code.join("\n").trim_end().to_string();
    (!code.is_empty()).then_some(code)
}

/// The directory segments two paths share.
fn shared_dirs(a: &str, b: &str) -> usize {
    let a: Vec<&str> = a.split('/').collect();
    let b: Vec<&str> = b.split('/').collect();
    a[..a.len().saturating_sub(1)]
        .iter()
        .zip(&b[..b.len().saturating_sub(1)])
        .take_while(|(x, y)| x == y)
        .count()
}

/// A function merged from the translation units that define it.
struct Merged {
    def: Def,
    /// units (by index) that define it, in order
    units: Vec<usize>,
    /// (call, unit index) in the order first seen
    calls: Vec<(Call, usize)>,
    /// (implicit destructor, unit index) in the order first seen
    implicit_dtors: Vec<(ImplicitDtor, usize)>,
    /// (specialized template receiver binding, unit index) in the order first seen
    template_bindings: Vec<(TemplateBinding, usize)>,
    /// Merged non-call references keyed by `(global_sym_idx, line)` -> OR'd access mask (P0-4).
    refs: BTreeMap<(u32, u32), u8>,
    /// Distinct `sem_hash` values observed in clean TUs (sorted, order-independent) (P0-4).
    clean_sem_hashes: BTreeSet<String>,
    /// Distinct `sem_hash` values observed across all TUs (fallback when all defining TUs failed).
    all_sem_hashes: BTreeSet<String>,
}

/// How the targets were found.
struct Targets {
    list: Vec<compdb::Target>,
    from_cmake: bool,
    /// for the report: `cmake`, `cmake-configure` or `folders`
    from: &'static str,
    /// Relative source path → compiling targets, in display preference order.
    by_file: HashMap<String, Vec<usize>>,
}

impl Targets {
    fn from_cmake(mut list: Vec<compdb::Target>, scope: &Scope) -> Self {
        // Interface sources are usage requirements. Their consumers own the compiled definitions.
        list.sort_by_key(|t| t.kind == "INTERFACE_LIBRARY");
        let mut by_file = HashMap::new();
        for (i, t) in list
            .iter()
            .enumerate()
            .take_while(|(_, t)| t.kind != "INTERFACE_LIBRARY")
        {
            for s in &t.sources {
                if let Some(r) = scope.relative(s) {
                    by_file.entry(r).or_insert_with(Vec::new).push(i);
                }
            }
        }
        Self {
            list,
            from_cmake: true,
            from: "cmake",
            by_file,
        }
    }

    /// One target per top folder of the units' files; files at the top go to `top`.
    fn from_folders(files: &[String], top: &str) -> Self {
        let mut names: Vec<String> = files.iter().map(|f| top_folder(f, top)).collect();
        names.sort();
        names.dedup();
        let list = names
            .into_iter()
            .map(|name| compdb::Target {
                name,
                executable: false,
                ..Default::default()
            })
            .collect();
        Self {
            list,
            from_cmake: false,
            from: "folders",
            by_file: HashMap::new(),
        }
    }

    fn index_of(&self, name: &str) -> Option<usize> {
        self.list.iter().position(|t| t.name == name)
    }

    /// Returns the index of target `name`, adding a non-executable synthetic target when absent
    /// so header definitions outside any target's sources keep a stable folder target (A7).
    fn ensure_folder_target(&mut self, name: String) -> usize {
        if let Some(i) = self.index_of(&name) {
            return i;
        }
        let i = self.list.len();
        self.list.push(compdb::Target {
            name,
            executable: false,
            ..Default::default()
        });
        i
    }

    /// Each CMake target's link closure, itself included, through interface libraries as
    /// `context::apply` follows it (`links` holds no `add_dependencies`); none for folders.
    fn linked(&self) -> Vec<BTreeSet<usize>> {
        if !self.from_cmake {
            return Vec::new();
        }
        let by_id: HashMap<&str, usize> = (self.list.iter().enumerate())
            .filter(|(_, t)| !t.id.is_empty())
            .map(|(i, t)| (t.id.as_str(), i))
            .collect();
        (0..self.list.len())
            .map(|t| {
                let (mut set, mut stack) = (BTreeSet::new(), vec![t]);
                while let Some(u) = stack.pop() {
                    if set.insert(u) {
                        stack.extend(
                            self.list[u]
                                .links
                                .iter()
                                .filter_map(|id| by_id.get(id.as_str()).copied()),
                        );
                    }
                }
                set
            })
            .collect()
    }
}

/// Where a call is, as far as its resolver knows: the caller's file, its unit (when the
/// definitions' units are known too) and its target.
pub(crate) struct Near<'a> {
    pub file: Option<&'a str>,
    pub unit: Option<usize>,
    pub target: Option<usize>,
}

/// The definition a call reaches among `list`, which share a USR: one in the caller's file and
/// unit (or, with no unit, its target), then one in its file or unit, one its target may own,
/// one a target it links (`linked`) may own, else the first. `file`, `units` and `owners`
/// give a definition's file, units and possible targets.
pub(crate) fn pick_definition<'f>(
    list: &[usize],
    near: &Near,
    linked: &[BTreeSet<usize>],
    file: impl Fn(usize) -> &'f str,
    units: impl Fn(usize) -> &'f [usize],
    owners: impl Fn(usize) -> Vec<usize>,
) -> Option<usize> {
    if let [one] = list {
        return Some(*one);
    }
    let same_file = |i| near.file == Some(file(i));
    let same_unit = |i| near.unit.is_some_and(|u| units(i).contains(&u));
    let same_target = |i| near.target.is_some_and(|t| owners(i).contains(&t));
    let same_place = |i| match near.unit {
        Some(_) => same_unit(i),
        None => same_target(i),
    };
    let links = near.target.and_then(|t| linked.get(t));
    let find = |p: &dyn Fn(usize) -> bool| list.iter().copied().find(|&i| p(i));
    find(&|i| same_file(i) && same_place(i))
        .or_else(|| find(&|i| same_file(i) || same_unit(i)))
        .or_else(|| find(&same_target))
        .or_else(|| find(&|i| links.is_some_and(|l| owners(i).iter().any(|t| l.contains(t)))))
        .or(list.first().copied())
}

fn top_folder(rel: &str, top: &str) -> String {
    match rel.split_once('/') {
        Some((d, _)) => d.to_string(),
        None => top.to_string(),
    }
}

/// The repository's units to parse, sorted by path, and the number left out.
fn select_units(
    all: Vec<Unit>,
    scope: &Scope,
    build: Option<&Path>,
) -> (Vec<(String, Unit)>, usize) {
    let total = all.len();
    let build = build.map(|b| scope.normalize(b));
    let mut out: Vec<(String, Unit)> = all
        .into_iter()
        .filter(|u| build.as_ref().is_none_or(|b| !paths::within(&u.file, b)))
        .filter(|u| {
            if !u
                .file
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("rc"))
            {
                return true;
            }
            let language = u.args.iter().enumerate().rev().find_map(|(i, arg)| {
                match arg.strip_prefix("-x")? {
                    "" => u.args.get(i + 1).map(String::as_str),
                    lang => Some(lang),
                }
            });
            matches!(
                language,
                Some("c" | "c++" | "c-header" | "c++-header" | "cpp-output" | "c++-cpp-output")
            )
        })
        .filter_map(|u| scope.relative(&u.file).map(|r| (r, u)))
        .collect();
    out.sort_by(|a, b| {
        (&a.0, &a.1.args, &a.1.outputs, &a.1.dir).cmp(&(&b.0, &b.1.args, &b.1.outputs, &b.1.dir))
    });
    let skipped = total - out.len();
    (out, skipped)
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
    /// Optional cache-warming shard `(k, n)` where `0 <= k < n`: parses only units with
    /// `i % n == k` into `cache` and returns an empty atlas without running `assemble` (B4).
    pub shard: Option<(usize, usize)>,
}

/// [`build`] with a parse cache: units whose result is in the cache are not parsed. The data is
/// the same.
pub fn build_with(o: &Options, extra: &Extra) -> anyhow::Result<Built> {
    let mut times = Vec::new();
    let mut timings = Vec::new();
    let t = Instant::now();
    if let Some((k, n)) = extra.shard {
        if k >= n {
            bail!("잘못된 --shard {k}/{n}: 0 <= K < N, N >= 1이어야 함");
        }
        if extra.cache.is_none() {
            bail!("--shard는 파싱 캐시(--cache-dir)가 필요함 (--no-cache와 함께 쓸 수 없음)");
        }
    }
    libclang_available().map_err(|e| anyhow::anyhow!(e))?;
    let cpp = o.config.cpp.clone().unwrap_or_default();
    let symlinks_keep = extra
        .symlinks_keep
        .unwrap_or_else(|| cpp.symlinks.as_deref() == Some("keep"));
    if !o.dir.is_dir() {
        bail!("{} 폴더가 없음", o.dir.display());
    }
    let root = paths::normalize_path(&o.dir, symlinks_keep);
    let mut exclude = o.config.exclude.clone();
    exclude.extend(cpp.exclude.iter().cloned());
    let mut raw_include_roots = cpp.include_roots.clone();
    raw_include_roots.extend(extra.include_roots.iter().cloned());
    let include_roots = vfs::parse_include_roots(&raw_include_roots, symlinks_keep)?;
    let mut raw_path_map = cpp.path_map.clone();
    raw_path_map.extend(extra.path_map.iter().cloned());
    let path_map = vfs::PathMap::parse(&raw_path_map)?;
    let overlay = extra
        .overlay
        .as_deref()
        .map(|p| paths::normalize_path(p, symlinks_keep));
    let overlay_vfs = vfs::OverlayVfs::prepare(&root, overlay.as_deref())?;
    let clang_resource_dir = extra
        .clang_resource_dir
        .clone()
        .or_else(|| cpp.clang_resource_dir.as_deref().map(PathBuf::from));
    let mut scope = Scope {
        root: root.clone(),
        exclude,
        generated: cpp
            .generated
            .clone()
            .unwrap_or_else(|| vec![".pb.h".into(), ".pb.cc".into()]),
        public: Vec::new(),
        symlinks_keep,
        include_roots,
        overlay,
        vfs_overlay: overlay_vfs.yaml_path().map(Path::to_path_buf),
        vfs_cxx_tail: Vec::new(),
        clang_resource_dir,
        no_ir: extra.no_ir,
        summary_labels: cpp.summary_labels.clone(),
        command_registrars: cpp.command_registrars.clone(),
        app_vars: cpp.app_vars.clone(),
        messages: cpp.messages.clone(),
    };
    let given = o
        .compile_commands
        .clone()
        .or_else(|| cpp.compile_commands.as_ref().map(|c| root.join(c)));
    let (cc, cmake_build) = match compdb::find(&root, given.as_deref())? {
        Some(p) => (p, extra.cmake_build.clone()),
        None if root.join("CMakeLists.txt").is_file() => {
            let build = compdb::build_dir(&root, cpp.build_dir.as_deref().map(Path::new))?;
            let cc = compdb::cmake_configure(&root, &build, &cpp.cmake_args)?;
            (cc, Some(build))
        }
        None => bail!(
            "{}에 compile_commands.json도 CMakeLists.txt도 없음. CMake가 아니면 bear -- make 같은 도구로 컴파일 명령을 만들고 --compile-commands로 줄 것",
            root.display()
        ),
    };
    let units = compdb::read_with_options(&cc, &path_map, symlinks_keep)?;
    // the File API reply next to the compile commands (CMake's build folder)
    let build_of_cc = cc.parent().map(Path::to_path_buf);
    let api_dir = cmake_build.clone().or(build_of_cc);
    let (units, skipped) = select_units(units, &scope, cmake_build.as_deref());
    if units.is_empty() {
        bail!(
            "{}에 이 저장소({})의 파일을 컴파일하는 명령이 없음",
            cc.display(),
            root.display()
        );
    }
    if scope.clang_resource_dir.is_none() && parse::probe_needs_resource_dir(&units[0].1) {
        scope.clang_resource_dir = parse::detect_resource_dir();
    }
    if scope.vfs_overlay.is_some()
        && let Some((_, sample)) = units.iter().find(|(_, u)| {
            let args = parse::clang_args(u);
            !parse::is_c(&u.file, &args) && parse::uses_default_cxx_stdlib(&args)
        })
    {
        scope.vfs_cxx_tail = parse::probe_vfs_cxx_tail(sample, &scope);
    }
    phase(&mut timings, "compdb", t.elapsed());
    if let (Some((k, n)), Some(cache)) = (extra.shard, extra.cache) {
        // the scope of an unsharded build's cache keys: the public paths, not the targets
        let project = tests_api::Project::read(api_dir.as_deref(), &scope);
        let scope = Scope {
            public: project.public_paths(),
            ..scope
        };
        let plain: Vec<Unit> = units
            .into_iter()
            .enumerate()
            .filter(|(i, _)| i % n == k)
            .map(|(_, (_, u))| u)
            .collect();
        let jobs = o.jobs.clamp(1, plain.len().max(1));
        let mut report = BuildReport {
            translation_units: plain.len(),
            compile_commands: cc.display().to_string(),
            skipped_units: skipped,
            jobs,
            ..Default::default()
        };
        let t = Instant::now();
        let mut session = cache.session(&scope, cmake_build.as_deref());
        let mut count = |_: usize, tu: Tu| count_failures(&mut report, &tu);
        let mut worker_rss = None;
        cache::parse(&mut session, &plain, jobs, &mut count, |misses, done| {
            worker_rss = parse_all(&scope, misses, jobs, o.worker, done)?;
            Ok(())
        })?;
        phase(&mut timings, "parse", t.elapsed());
        times.push(("파싱", t.elapsed().as_secs_f64()));
        report.cache = Some(session.stats);
        report.timings = timings;
        report.peak_rss_bytes = current_peak_rss_bytes();
        report.worker_peak_rss_bytes = worker_rss;
        return Ok(Built {
            atlas: Atlas {
                schema: atlas_model::SCHEMA.into(),
                repo: o.repo.clone(),
                index: None,
                snapshot: None,
                compile_config: None,
                surfaces: None,
                refs: None,
                no_code: None,
                crates: Vec::new(),
                base: Base {
                    test_coverage: None,
                    commit: o.commit.clone(),
                    functions: Vec::new(),
                    edges: Vec::new(),
                    commands: Vec::new(),
                    tests: None,
                },
                commits: None,
                tests: None,
                couplings: None,
                policy: None,
                ui: None,
                statechart: None,
            },
            tcl: Default::default(),
            py: Default::default(),
            report,
            times,
        });
    }
    let t_targets = Instant::now();
    let top = o.repo.name.clone();
    let folders = || {
        Targets::from_folders(
            &units.iter().map(|(r, _)| r.clone()).collect::<Vec<_>>(),
            &top,
        )
    };
    let mut targets_note = None;
    let targets = if cmake_build.is_some() {
        match api_dir
            .as_deref()
            .map(|d| compdb::file_api_targets_with(d, symlinks_keep))
            .transpose()?
            .flatten()
        {
            Some(list) if !list.is_empty() => Targets::from_cmake(list, &scope),
            _ => folders(),
        }
    } else {
        // compile commands made outside: CMake's targets when the repository is a CMake
        // project, else its top folders (C3-2)
        match compdb::targets_for(&root, &cc, &cpp.cmake_args) {
            Ok(Some((list, from))) => {
                let mut t = Targets::from_cmake(list, &scope);
                let outside = units
                    .iter()
                    .filter(|(r, _)| !t.by_file.contains_key(r))
                    .count();
                if outside == 0 {
                    t.from = from;
                    t
                } else {
                    targets_note = Some(format!(
                        "CMake 타깃의 소스에 없는 번역 단위 {outside}개가 있어 맨 위 폴더를 타깃으로 씀"
                    ));
                    folders()
                }
            }
            Ok(None) => folders(),
            Err(e) => {
                let first = e.lines().next().unwrap_or_default().to_string();
                targets_note = Some(format!(
                    "CMake 타깃을 얻지 못해 맨 위 폴더를 타깃으로 씀: {first}"
                ));
                folders()
            }
        }
    };
    times.push(("컴파일 명령", t.elapsed().as_secs_f64()));

    let project = tests_api::Project::read(api_dir.as_deref(), &scope);
    // a library in a header the project installs is its own, not vendored (vendored.rs, C3-5)
    let scope = Scope {
        public: project.public_paths(),
        ..scope
    };
    phase(&mut timings, "targets", t_targets.elapsed());
    let t = Instant::now();
    let jobs = o.jobs.max(1).min(units.len());
    let plain: Vec<Unit> = units.iter().map(|(_, u)| u.clone()).collect();
    // 17-12: each result is gathered (its definitions merged) as soon as the ones before it are,
    // not after every unit is held
    let unit_owners: Vec<Vec<usize>> = units
        .iter()
        .map(|(r, u)| unit_owners_of(&targets, &scope, r, u, &o.repo.name))
        .collect();
    // the targets compiling each unit variant: its group (C-1)
    let groups = {
        let mut sets: HashMap<&[usize], usize> = HashMap::new();
        unit_owners
            .iter()
            .map(|owners| {
                let n = sets.len();
                *sets.entry(owners.as_slice()).or_insert(n)
            })
            .collect()
    };
    let mut file_counts: HashMap<&str, usize> = HashMap::new();
    for (r, _) in &units {
        *file_counts.entry(r.as_str()).or_default() += 1;
    }
    let multi_variant_files: HashSet<String> = file_counts
        .into_iter()
        .filter(|&(_, n)| n > 1)
        .map(|(f, _)| f.to_string())
        .collect();
    let mut gathered = Gather::new(unit_owners, groups, multi_variant_files);
    // the results are gathered on this thread between the parses: "gather" is that time, and
    // "parse" the rest of this step
    let mut gather_time = std::time::Duration::ZERO;
    let mut gather = |_: usize, tu: Tu| {
        let t = Instant::now();
        gathered.add(tu);
        gather_time += t.elapsed();
    };
    let mut worker_rss = None;
    let cache_stats = match extra.cache {
        Some(c) => {
            let mut session = c.session(&scope, cmake_build.as_deref());
            cache::parse(&mut session, &plain, jobs, &mut gather, |misses, done| {
                worker_rss = parse_all(&scope, misses, jobs, o.worker, done)?;
                Ok(())
            })?;
            Some(session.stats)
        }
        None => {
            let mut progress = cache::progress(plain.len());
            let mut order = cache::InOrder::new(&mut gather);
            worker_rss = parse_all(&scope, &plain, jobs, o.worker, &mut |i, tu| {
                progress(false);
                order.put(i, tu)
            })?;
            None
        }
    };
    drop(plain);
    phase(
        &mut timings,
        "parse",
        t.elapsed().saturating_sub(gather_time),
    );
    phase(&mut timings, "gather", gather_time);
    times.push(("파싱", t.elapsed().as_secs_f64()));

    let t = Instant::now();
    let source = atlas_extract::source_input::SourceReader::new(&root);
    let read = |rel: &str| {
        let disk = vfs::resolve_relative(
            &scope.root,
            scope.overlay.as_deref(),
            &scope.include_roots,
            rel,
        );
        source.read_from(rel, &disk)
    };
    let snapshot = extra.snapshot_id.as_ref().map(|id| SnapshotMeta {
        id: id.clone(),
        label: extra.snapshot_label.clone(),
        tool_version: Some(env!("CARGO_PKG_VERSION").into()),
    });
    let (atlas, tcl, py, mut report) = assemble(
        o, &scope, targets, &project, &units, gathered, &read, snapshot,
    );
    drop(overlay_vfs);
    report.compile_commands = cc.display().to_string();
    let mut src_input = source.finish();
    src_input.snapshot_id = extra.snapshot_id.clone();
    src_input.snapshot_label = extra.snapshot_label.clone();
    report.source_input = Some(src_input);
    report.cmake_build_dir = cmake_build.map(|b| b.display().to_string());
    report.skipped_units = skipped;
    report.targets_note = targets_note;
    report.jobs = jobs;
    report.cache = cache_stats;
    phase(&mut timings, "assemble", t.elapsed());
    report.timings = timings;
    report.peak_rss_bytes = current_peak_rss_bytes();
    report.worker_peak_rss_bytes = worker_rss;
    times.push(("합치기", t.elapsed().as_secs_f64()));
    Ok(Built {
        atlas,
        tcl,
        py,
        report,
        times,
    })
}

/// Deterministic compile configuration derived strictly from compile-command arguments (A5).
fn compile_config_of(units: &[(String, Unit)]) -> Option<CompileConfig> {
    if units.is_empty() {
        return None;
    }
    let mut explicit_targets: BTreeSet<String> = BTreeSet::new();
    let mut units_with_target = 0usize;
    let mut stds: BTreeSet<String> = BTreeSet::new();
    let mut define_sets: BTreeSet<Vec<(String, String)>> = BTreeSet::new();
    let mut common_defines: Option<BTreeMap<String, String>> = None;

    for (_, unit) in units {
        let mut unit_target: Option<String> = None;
        let mut it = unit.args.iter().skip(1);
        while let Some(arg) = it.next() {
            if let Some(rest) = arg.strip_prefix("--target=") {
                if !rest.is_empty() {
                    unit_target = Some(rest.to_string());
                }
            } else if let Some(rest) = arg.strip_prefix("-target=") {
                if !rest.is_empty() {
                    unit_target = Some(rest.to_string());
                }
            } else if arg == "--target" || arg == "-target" {
                if let Some(next) = it.next()
                    && !next.is_empty()
                {
                    unit_target = Some(next.clone());
                }
            } else if let Some(std) = arg
                .strip_prefix("-std=")
                .or_else(|| arg.strip_prefix("--std="))
                .or_else(|| arg.strip_prefix("/std:"))
                && !std.is_empty()
            {
                stds.insert(std.to_string());
            }
        }
        if let Some(t) = unit_target {
            units_with_target += 1;
            explicit_targets.insert(t);
        }
        let defs: BTreeMap<String, String> = active_defines(&unit.args).into_iter().collect();
        define_sets.insert(defs.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
        common_defines = Some(match common_defines {
            None => defs,
            Some(mut cur) => {
                cur.retain(|k, v| defs.get(k) == Some(v));
                cur
            }
        });
    }

    let target = (units_with_target == units.len() && explicit_targets.len() == 1)
        .then(|| explicit_targets.into_iter().next())
        .flatten();
    let stds = (!stds.is_empty()).then(|| stds.into_iter().collect::<Vec<_>>());
    let any_defines = define_sets.iter().any(|s| !s.is_empty());
    let defines = common_defines
        .map(|m| {
            m.into_iter()
                .map(|(k, v)| if v == "1" { k } else { format!("{k}={v}") })
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty());
    let define_sets = any_defines.then_some(define_sets.len() as u32);

    if target.is_none() && stds.is_none() && defines.is_none() && define_sets.is_none() {
        return None;
    }
    Some(CompileConfig {
        target,
        stds,
        defines,
        define_sets,
    })
}

/// Macro definitions active in a unit's normalized clang arguments (`-D`/`-U` in order).
fn active_defines(args: &[String]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        if let Some(rest) = a.strip_prefix("-D") {
            let v = if rest.is_empty() {
                it.next().map(String::as_str)
            } else {
                Some(rest)
            };
            if let Some(d) = v.filter(|s| !s.is_empty()) {
                let (k, val) = d.split_once('=').unwrap_or((d, "1"));
                out.insert(k.to_string(), val.to_string());
            }
        } else if let Some(rest) = a.strip_prefix("-U") {
            let v = if rest.is_empty() {
                it.next().map(String::as_str)
            } else {
                Some(rest)
            };
            if let Some(k) = v {
                out.remove(k);
            }
        }
    }
    out
}

/// The owning targets of one compilation variant: matched from `unit.outputs` (`CMakeFiles/<t>.dir`),
/// else a non-CMake output path segment, else CMake File API `compileGroups` defines, else all
/// targets listing `rel` (or its top folder).
fn unit_owners_of(
    targets: &Targets,
    scope: &Scope,
    rel: &str,
    unit: &Unit,
    top: &str,
) -> Vec<usize> {
    let Some(cands) = targets.by_file.get(rel).filter(|v| !v.is_empty()) else {
        return targets
            .index_of(&top_folder(rel, top))
            .into_iter()
            .collect();
    };
    let mut deduped: Vec<usize> = Vec::with_capacity(cands.len());
    for &t in cands {
        if !deduped.contains(&t) {
            deduped.push(t);
        }
    }
    if deduped.len() <= 1 {
        return deduped;
    }
    let mut cmake_dirs: Vec<String> = Vec::new();
    let mut all_segs: Vec<Vec<String>> = Vec::new();
    for out in &unit.outputs {
        let s = out.to_string_lossy();
        let segs: Vec<String> = s.split(['/', '\\']).map(str::to_owned).collect();
        for pair in segs.windows(2) {
            if pair[0] == "CMakeFiles"
                && let Some(name) = pair[1].strip_suffix(".dir")
            {
                cmake_dirs.push(name.to_owned());
            }
        }
        all_segs.push(segs);
    }
    if !cmake_dirs.is_empty() {
        let matched: Vec<usize> = deduped
            .iter()
            .copied()
            .filter(|&t| cmake_dirs.iter().any(|n| n == &targets.list[t].name))
            .collect();
        if !matched.is_empty() {
            return matched;
        }
    }
    if !all_segs.is_empty() {
        let matched: Vec<usize> = deduped
            .iter()
            .copied()
            .filter(|&t| {
                let name = &targets.list[t].name;
                let dir = format!("{name}.dir");
                all_segs
                    .iter()
                    .any(|segs| segs.iter().any(|s| s == name || s == &dir))
            })
            .collect();
        if !matched.is_empty() && matched.len() < deduped.len() {
            return matched;
        }
    }
    let defs = active_defines(&unit.args);
    let mut scored: Vec<(usize, usize)> = Vec::new();
    let mut all_have_groups = true;
    for &t in &deduped {
        let target = &targets.list[t];
        let group = target
            .sources
            .iter()
            .zip(&target.source_groups)
            .find_map(|(s, g)| (scope.relative(s).as_deref() == Some(rel)).then_some(*g))
            .flatten();
        let Some(t_defs) = group.and_then(|g| target.compile_defines.get(g)) else {
            all_have_groups = false;
            break;
        };
        let fits = t_defs.iter().all(|d| {
            let (k, val) = d.split_once('=').unwrap_or((d.as_str(), "1"));
            defs.get(k).is_some_and(|v| v == val)
        });
        if fits {
            scored.push((t, t_defs.len()));
        }
    }
    if all_have_groups && !scored.is_empty() {
        let best = scored.iter().map(|&(_, n)| n).max().unwrap_or(0);
        let matched: Vec<usize> = scored
            .into_iter()
            .filter(|&(_, n)| n == best)
            .map(|(t, _)| t)
            .collect();
        if matched.len() < deduped.len() {
            return matched;
        }
    }
    deduped
}

/// The units' results as they come, one at a time in the units' order (17-12): what the report
/// counts of each, its definitions merged into the functions so far, and the rest of the result,
/// kept for the steps that read every unit's facts (tests, CLI, HTTP, indirect edges). The units
/// are not all held whole at once: a header function read by hundreds of units is kept once as
/// soon as each unit comes, and the copies are let go with their unit.
/// The unit's failure and error lines in the report's counts.
fn count_failures(report: &mut BuildReport, tu: &Tu) {
    if let Some(f) = &tu.failed {
        report.failed_units.push(format!("{}: {f}", tu.file));
    }
    if tu.error_count > 0 {
        report.units_with_errors += 1;
        for e in &tu.errors {
            if report.errors.len() < ERRORS_KEPT {
                report.errors.push(format!("{}: {e}", tu.file));
            }
        }
    }
    report.error_categories.add(&tu.error_categories);
}

#[derive(Default)]
struct Gather {
    /// the failed units and the error lines of the report
    report: BuildReport,
    /// the call sites' counts (their places are in `unresolved_at`)
    sites: Sites,
    /// the unresolved calls' places, each once, in the order first seen (C3-3), and how many
    /// unresolved calls each stands for across the units
    unresolved_at: IndexMap<String, usize>,
    /// definitions merged by (USR, file, line): one function seen by several units is one, and
    /// two programs' functions of the same name (each `main`) stay two
    merged: Vec<Merged>,
    /// USR → (file, start line, primary-file variant unit, merged index)
    by_key: atlas_model::fx::FxHashMap<String, Vec<DefEntry>>,
    /// C3-3: (merged index, position) → the kept calls there (indices into its `calls`). A
    /// header function read by hundreds of units brings its calls from each; looking them up in
    /// the kept list was quadratic in a large C++ repository
    kept_calls: atlas_model::fx::FxHashMap<(usize, parse::At), Vec<usize>>,
    /// (merged index, position) → kept implicit destructors there (indices into `implicit_dtors`)
    kept_dtors: atlas_model::fx::FxHashMap<(usize, parse::At), Vec<usize>>,
    /// (merged index, position) → kept template bindings there (indices into `template_bindings`)
    kept_bindings: atlas_model::fx::FxHashMap<(usize, parse::At), Vec<usize>>,
    /// virtual method → the methods it overrides directly
    bases: HashMap<String, Vec<String>>,
    /// each unit's result without its definitions, virtual methods, error lines, unresolved
    /// places and what only parsing and the cache read, and without the facts that repeat
    /// earlier ones (`Gather::add`)
    tus: Vec<Tu>,
    /// unit → whether parsing failed, emitted error diagnostics, or missed an `#include` (A6)
    unit_bad: Vec<bool>,
    /// unit → owning targets
    unit_owners: Vec<Vec<usize>>,
    /// unit → group: the units the same targets compile, all tests or all not (C-1)
    groups: Vec<usize>,
    /// source files compiled as multiple distinct units: primary-file definitions stay per-unit
    multi_variant_files: HashSet<String>,
    /// (merged index, list, place) → the groups of the units that showed a kept call (0),
    /// implicit destructor (1) or template binding (2), once one of another group than the
    /// first showed it: a test unit may come first (`production_first`)
    witnesses: Witnesses,
    /// virtual method → the groups of the units that declare or define it
    base_groups: HashMap<String, Vec<u64>>,
    /// the facts kept so far that `Gather::add` drops repeats of
    seen_word_calls: Seen,
    seen_call_facts: Seen,
    seen_classes: Seen,
    /// Deduplicated global repository non-call symbol table across all gathered TUs (C1).
    ref_symbols: Vec<parse::RawRefSymbol>,
    /// `symbol` (Clang USR or `macro:<file>:<line>:<name>`) -> index into `ref_symbols`.
    ref_sym_by_key: HashMap<String, u32>,
}

/// (file, start line, primary-file variant unit, merged index).
type DefEntry = (String, u32, Option<usize>, usize);

/// Facts kept from the units so far, by (group, hash): (unit, place in its kept list).
type Seen = atlas_model::fx::FxHashMap<(Option<usize>, u64), Vec<(usize, usize)>>;

type Witnesses = atlas_model::fx::FxHashMap<(usize, u8, usize), Vec<u64>>;

/// Group `g` in bit set `bits`.
fn add_group(bits: &mut Vec<u64>, g: usize) {
    if bits.len() <= g / 64 {
        bits.resize(g / 64 + 1, 0);
    }
    bits[g / 64] |= 1 << (g % 64);
}

fn has_group(bits: &[u64], g: usize) -> bool {
    bits.get(g / 64).is_some_and(|w| w >> (g % 64) & 1 == 1)
}

/// Unit `ui` showed again the fact at `key`, which unit `first` showed first.
fn witness(w: &mut Witnesses, groups: &[usize], key: (usize, u8, usize), first: usize, ui: usize) {
    if groups[first] != groups[ui] {
        let bits = w.entry(key).or_default();
        add_group(bits, groups[first]);
        add_group(bits, groups[ui]);
    }
}

/// A hash of `x` that finds the facts it may equal (the same in every run).
fn hash_of(x: &impl std::hash::Hash) -> u64 {
    use std::hash::Hasher;
    let mut h = atlas_model::fx::FxHasher::default();
    x.hash(&mut h);
    h.finish()
}

/// `list`, unit `ui`'s facts, without those equal to one kept before (from an earlier unit, or
/// earlier in `list`) in the same `group`; `kept` gives an earlier unit's kept list. The hash
/// only finds the candidates: a fact is dropped only when it is equal to one.
fn keep_new<'a, T: PartialEq + 'a>(
    list: Vec<T>,
    ui: usize,
    group: Option<usize>,
    seen: &mut Seen,
    hash: impl Fn(&T) -> u64,
    kept: impl Fn(usize) -> &'a [T],
) -> Vec<T> {
    let mut out: Vec<T> = Vec::new();
    for x in list {
        let places = seen.entry((group, hash(&x))).or_default();
        let repeat = places.iter().any(|&(u, p)| {
            if u == ui {
                out[p] == x
            } else {
                kept(u)[p] == x
            }
        });
        if !repeat {
            places.push((ui, out.len()));
            out.push(x);
        }
    }
    out.shrink_to_fit();
    out
}

/// Adds `overrides` to the methods `usr` overrides directly, each once.
fn add_bases(bases: &mut HashMap<String, Vec<String>>, usr: &str, overrides: &[String]) {
    if overrides.is_empty() {
        return;
    }
    let add = |e: &mut Vec<String>| {
        for b in overrides {
            if !e.contains(b) {
                e.push(b.clone());
            }
        }
    };
    match bases.get_mut(usr) {
        Some(e) => add(e),
        None => {
            let mut e = Vec::new();
            add(&mut e);
            bases.insert(usr.to_string(), e);
        }
    }
}

impl Gather {
    /// Gathers the units whose owners are `unit_owners` and groups are `groups`.
    fn new(
        unit_owners: Vec<Vec<usize>>,
        groups: Vec<usize>,
        multi_variant_files: HashSet<String>,
    ) -> Self {
        Self {
            unit_owners,
            groups,
            multi_variant_files,
            ..Self::default()
        }
    }

    /// Adds what unit `ui` says method `usr` overrides directly.
    fn add_bases(&mut self, ui: usize, usr: &str, overrides: &[String]) {
        if !overrides.is_empty() {
            add_bases(&mut self.bases, usr, overrides);
            add_group(
                self.base_groups.entry(usr.into()).or_default(),
                self.groups[ui],
            );
        }
    }

    fn intern_ref_symbols(&mut self, syms: Vec<parse::RawRefSymbol>) -> Vec<u32> {
        // SHA-256("") truncated to 16 hex: empty field list on a forward-declared record.
        const EMPTY_RECORD_SIG: &str = "{e3b0c44298fc1c14}";
        let mut remap = Vec::with_capacity(syms.len());
        for s in syms {
            let ix = match self.ref_sym_by_key.get(&s.symbol) {
                Some(&existing) => {
                    let cur = &mut self.ref_symbols[existing as usize];
                    // Pick canonical location deterministically across TU arrival orders.
                    if (&s.file, s.line) < (&cur.file, cur.line) {
                        cur.file = s.file;
                        cur.line = s.line;
                    }
                    // Prefer a full definition signature over an empty/forward-decl one; break ties
                    // by lexicographic order so depHash is independent of TU arrival order.
                    let rank = |sig: &str| -> u8 {
                        if sig.is_empty() {
                            2
                        } else if sig.ends_with(EMPTY_RECORD_SIG) {
                            1
                        } else {
                            0
                        }
                    };
                    if (rank(&s.sig), s.sig.as_str()) < (rank(&cur.sig), cur.sig.as_str()) {
                        cur.sig = s.sig;
                    }
                    existing
                }
                None => {
                    let ix = self.ref_symbols.len() as u32;
                    self.ref_sym_by_key.insert(s.symbol.clone(), ix);
                    self.ref_symbols.push(s);
                    ix
                }
            };
            remap.push(ix);
        }
        remap
    }

    /// Takes the next unit's result.
    fn add(&mut self, mut tu: Tu) {
        let ui = self.tus.len();
        let bad = tu.failed.is_some() || tu.error_count > 0 || tu.missing_include;
        self.unit_bad.push(bad);
        self.count(&mut tu);
        self.report.refs_op_unknown += tu.refs_op_unknown;
        for v in std::mem::take(&mut tu.virtuals) {
            self.add_bases(ui, &v.usr, &v.overrides);
        }
        let ref_remap = self.intern_ref_symbols(std::mem::take(&mut tu.ref_symbols));
        let defs = std::mem::take(&mut tu.defs);
        for mut d in defs {
            if !ref_remap.is_empty() {
                for r in &mut d.refs {
                    if let Some(&global) = ref_remap.get(r.sym as usize) {
                        r.sym = global;
                    }
                }
            }
            self.merge(ui, &tu.file, d);
        }
        tu.includes = Vec::new();
        tu.vendored = Vec::new();
        self.drop_repeats(ui, &mut tu);
        self.tus.push(tu);
    }

    /// Drops the facts of `tu` that repeat one kept from an earlier unit, where the step that
    /// reads them uses only the first of equal ones (17-12): a header's facts come again from
    /// every unit that includes it, and were most of what the units' results kept.
    /// - CLI calls: `cli::commands` takes a call once per (function, callee, argument, word,
    ///   branch)
    /// - call facts of the indirect edges: `indirect`'s channels take a fact once per unit
    ///   target, so only one from a unit of the same group (the targets compiling it) is dropped
    /// - classes: `tests_api::Found::new` adds a class's public members to the first of its USR;
    ///   an equal one adds none
    fn drop_repeats(&mut self, ui: usize, tu: &mut Tu) {
        let tus = &self.tus;
        let target = self.groups.get(ui).copied();
        tu.cli.calls = keep_new(
            std::mem::take(&mut tu.cli.calls),
            ui,
            target,
            &mut self.seen_word_calls,
            |c| hash_of(&(&c.func, &c.callee, c.arg, &c.word, c.branch)),
            |u| &tus[u].cli.calls,
        );
        // a unit of the same group: a test unit's fact does not stand for a production one
        tu.indirect.calls = keep_new(
            std::mem::take(&mut tu.indirect.calls),
            ui,
            target,
            &mut self.seen_call_facts,
            |c| hash_of(&(&c.owner, &c.usr, c.dynamic, c.fwd, &c.obj, &c.obj_t)),
            |u| &tus[u].indirect.calls,
        );
        tu.tests_api.classes = keep_new(
            std::mem::take(&mut tu.tests_api.classes),
            ui,
            None,
            &mut self.seen_classes,
            |c| hash_of(&(&c.usr, c.line, c.exported, &c.public)),
            |u| &tus[u].tests_api.classes,
        );
    }

    /// The unit's failure, error lines and call sites in the report's counts; its error lines
    /// and unresolved places are taken.
    fn count(&mut self, tu: &mut Tu) {
        count_failures(&mut self.report, tu);
        tu.errors = Vec::new();
        let (s, sites) = (&mut tu.sites, &mut self.sites);
        sites.total += s.total;
        sites.repo += s.repo;
        sites.external += s.external;
        sites.indirect += s.indirect;
        sites.dependent += s.dependent;
        sites.unresolved += s.unresolved;
        sites.copies += s.copies;
        sites.conversions += s.conversions;
        sites.type_param += s.type_param;
        // C3-3: a set that keeps the order, so that a large repository's tens of thousands of
        // unresolved calls are not compared with each other
        for u in std::mem::take(&mut s.unresolved_at) {
            *self.unresolved_at.entry(u).or_default() += 1;
        }
    }

    /// Merges a definition of unit `ui`. 17-2: it is moved here, not copied, and one seen
    /// again is dropped with its unit's copy.
    fn merge(&mut self, ui: usize, tu_file: &str, mut d: Def) {
        self.add_bases(ui, &d.usr, &d.overrides);
        let variant =
            (d.file == tu_file && self.multi_variant_files.contains(&d.file)).then_some(ui);
        let found = self.by_key.get(d.usr.as_str()).and_then(|l| {
            l.iter()
                .find(|(f, line, v, _)| *f == d.file && *line == d.start.line && *v == variant)
                .map(|x| x.3)
        });
        let calls = std::mem::take(&mut d.calls);
        let implicit_dtors = std::mem::take(&mut d.implicit_dtors);
        let template_bindings = std::mem::take(&mut d.template_bindings);
        let refs = std::mem::take(&mut d.refs);
        let sem_hash = d.sem_hash.take();
        let incoming_clean = !self.unit_bad[ui];
        match found {
            Some(i) => {
                let m = &mut self.merged[i];
                let prev_all_bad = m.units.iter().all(|&u| self.unit_bad[u]);
                m.units.push(ui);
                let mut decl_site = d.decl_site;
                let mut access = d.access;
                if incoming_clean && prev_all_bad {
                    // Prefer clean TU definition metadata over an earlier error TU's partial def,
                    // while still keeping the union of calls, dtors, bindings, and qualifiers.
                    m.def.kind = d.kind;
                    m.def.template = d.template;
                    m.def.scope = d.scope;
                    m.def.namespaces = d.namespaces;
                    m.def.name = d.name;
                    m.def.params = d.params;
                    m.def.start = d.start;
                    m.def.end = d.end;
                    m.def.body_line = d.body_line;
                    m.def.internal = d.internal;
                    m.def.comment = d.comment;
                    if let Some(ds) = decl_site.take() {
                        m.def.decl_site = Some(ds);
                    }
                    if let Some(acc) = access.take() {
                        m.def.access = Some(acc);
                    }
                }
                let (w, groups) = (&mut self.witnesses, &self.groups);
                for c in calls {
                    let kept = self.kept_calls.entry((i, c.at)).or_default();
                    match kept.iter().find(|&&k| {
                        let prev = &m.calls[k].0;
                        prev.usr == c.usr
                            && prev.dynamic == c.dynamic
                            && prev.inferred == c.inferred
                            && prev.recv_slot == c.recv_slot
                            && prev.pending == c.pending
                    }) {
                        Some(&k) => witness(w, groups, (i, 0, k), m.calls[k].1, ui),
                        None => {
                            kept.push(m.calls.len());
                            m.calls.push((c, ui));
                        }
                    }
                }
                for dtor in implicit_dtors {
                    let kept = self.kept_dtors.entry((i, dtor.at)).or_default();
                    match kept.iter().find(|&&k| {
                        let prev = &m.implicit_dtors[k].0;
                        prev.usr == dtor.usr
                            && prev.base_cleanup == dtor.base_cleanup
                            && prev.dynamic == dtor.dynamic
                            && prev.recv_slot == dtor.recv_slot
                    }) {
                        Some(&k) => witness(w, groups, (i, 1, k), m.implicit_dtors[k].1, ui),
                        None => {
                            kept.push(m.implicit_dtors.len());
                            m.implicit_dtors.push((dtor, ui));
                        }
                    }
                }
                for usr in d.dead_dtors {
                    if !m.def.dead_dtors.contains(&usr) {
                        m.def.dead_dtors.push(usr);
                    }
                }
                for tb in template_bindings {
                    let kept = self.kept_bindings.entry((i, tb.at)).or_default();
                    match kept.iter().find(|&&k| {
                        let prev = &m.template_bindings[k].0;
                        prev.callee_usr == tb.callee_usr
                            && prev.binding_key == tb.binding_key
                            && prev.targets == tb.targets
                            && prev.steps == tb.steps
                    }) {
                        Some(&k) => witness(w, groups, (i, 2, k), m.template_bindings[k].1, ui),
                        None => {
                            kept.push(m.template_bindings.len());
                            m.template_bindings.push((tb, ui));
                        }
                    }
                }
                if m.def.decl_site.is_none() && decl_site.is_some() {
                    m.def.decl_site = decl_site;
                }
                if m.def.access.is_none() && access.is_some() {
                    m.def.access = access;
                }
                for q in d.qualifiers {
                    if !m.def.qualifiers.contains(&q) {
                        m.def.qualifiers.push(q);
                    }
                }
                for ov in d.override_refs {
                    if !m.def.override_refs.contains(&ov) {
                        m.def.override_refs.push(ov);
                    }
                }
                for at in d.unresolved_at {
                    if !m.def.unresolved_at.contains(&at) {
                        m.def.unresolved_at.push(at);
                    }
                }
                for r in refs {
                    *m.refs.entry((r.sym, r.line)).or_insert(0) |= r.access;
                }
                if let Some(h) = sem_hash {
                    if incoming_clean {
                        m.clean_sem_hashes.insert(h.clone());
                    }
                    m.all_sem_hashes.insert(h);
                }
                m.def.sem_lines = m.def.sem_lines.max(d.sem_lines);
            }
            None => {
                let i = self.merged.len();
                for (k, c) in calls.iter().enumerate() {
                    self.kept_calls.entry((i, c.at)).or_default().push(k);
                }
                for (k, dtor) in implicit_dtors.iter().enumerate() {
                    self.kept_dtors.entry((i, dtor.at)).or_default().push(k);
                }
                for (k, tb) in template_bindings.iter().enumerate() {
                    self.kept_bindings.entry((i, tb.at)).or_default().push(k);
                }
                self.by_key.entry(d.usr.clone()).or_default().push((
                    d.file.clone(),
                    d.start.line,
                    variant,
                    i,
                ));
                let mut merged_refs = BTreeMap::new();
                for r in refs {
                    *merged_refs.entry((r.sym, r.line)).or_insert(0) |= r.access;
                }
                let mut clean_sem_hashes = BTreeSet::new();
                let mut all_sem_hashes = BTreeSet::new();
                if let Some(h) = sem_hash {
                    if incoming_clean {
                        clean_sem_hashes.insert(h.clone());
                    }
                    all_sem_hashes.insert(h);
                }
                self.merged.push(Merged {
                    def: d,
                    units: vec![ui],
                    calls: calls.into_iter().map(|c| (c, ui)).collect(),
                    implicit_dtors: implicit_dtors.into_iter().map(|c| (c, ui)).collect(),
                    template_bindings: template_bindings.into_iter().map(|c| (c, ui)).collect(),
                    refs: merged_refs,
                    clean_sem_hashes,
                    all_sem_hashes,
                });
            }
        }
    }
}

/// C-1: what production units show, once the tests are known. A call, implicit destructor or
/// template binding a test unit showed first goes to the first production unit that showed it too;
/// the bases returned are the methods production units declare or define. `kept`: each merged
/// function's index when the witnesses were taken (`cut_code`).
fn production_first(
    merged: &mut [Merged],
    (witnesses, kept): (Witnesses, &[usize]),
    groups: &[usize],
    test: &[bool],
    bases: &HashMap<String, Vec<String>>,
    base_groups: &HashMap<String, Vec<u64>>,
) -> HashMap<String, Vec<String>> {
    let mut now = vec![None; kept.iter().max().map_or(0, |&k| k + 1)];
    for (i, &k) in kept.iter().enumerate() {
        now[k] = Some(i);
    }
    for ((before, list, k), bits) in witnesses {
        let Some(&Some(i)) = now.get(before) else {
            continue;
        };
        let Merged {
            units,
            calls,
            implicit_dtors,
            template_bindings,
            ..
        } = &mut merged[i];
        let unit = match list {
            0 => &mut calls[k].1,
            1 => &mut implicit_dtors[k].1,
            _ => &mut template_bindings[k].1,
        };
        if test[*unit]
            && let Some(&u) = (units.iter()).find(|&&u| !test[u] && has_group(&bits, groups[u]))
        {
            *unit = u;
        }
    }
    let mut product = Vec::new();
    for (u, &g) in groups.iter().enumerate() {
        if !test[u] {
            add_group(&mut product, g);
        }
    }
    (bases.iter())
        .filter(|(usr, _)| {
            let bits = &base_groups[usr.as_str()];
            bits.iter().zip(&product).any(|(a, b)| a & b != 0)
        })
        .map(|(usr, b)| (usr.clone(), b.clone()))
        .collect()
}

/// The call-site counts and the first unresolved places in the report; the calls at a place
/// whose line the compiled IR resolved to a repository function (`recovered`) count as
/// dependent, and the place is not listed.
fn report_sites(
    report: &mut BuildReport,
    sites: &Sites,
    unresolved_at: IndexMap<String, usize>,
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
fn label_at(label: &str) -> Option<(&str, u32)> {
    label.match_indices(' ').find_map(|(i, _)| {
        let (file, line) = label[..i].rsplit_once(':')?;
        Some((file, line.parse().ok()?))
    })
}

/// Sorts the merged functions by file and start and gives each its code; functions whose text
/// cannot be cut are left out. The functions of a file are next to each other then, so each file
/// is read and split into lines once (17-2: splitting it again for each of its functions was
/// most of this step). Returns the codes and each function's index before.
fn cut_code(
    merged: &mut Vec<Merged>,
    read: &dyn Fn(&str) -> Option<String>,
) -> (Vec<String>, Vec<usize>) {
    let mut order: Vec<usize> = (0..merged.len()).collect();
    order.sort_by(|&a, &b| {
        let (am, bm) = (&merged[a], &merged[b]);
        (am.def.file.as_str(), am.def.start, &am.units).cmp(&(
            bm.def.file.as_str(),
            bm.def.start,
            &bm.units,
        ))
    });
    let mut codes: Vec<String> = Vec::with_capacity(merged.len());
    let mut kept = Vec::with_capacity(merged.len());
    for run in order.chunk_by(|&a, &b| merged[a].def.file == merged[b].def.file) {
        let Some(text) = read(&merged[run[0]].def.file) else {
            continue;
        };
        let lines: Vec<&str> = text.lines().collect();
        for &k in run {
            if let Some(c) = cut_lines(&lines, merged[k].def.start, merged[k].def.end) {
                codes.push(c);
                kept.push(k);
            }
        }
    }
    let mut slots: Vec<Option<Merged>> = std::mem::take(merged).into_iter().map(Some).collect();
    merged.extend(kept.iter().filter_map(|&k| slots[k].take()));
    (codes, kept)
}

/// Give each function its file's target or, for a header, the nearest source target; headers
/// outside any target's directory (and all headers in folder mode) use their own top folder so
/// IDs do not shift with the set of translation units (A7).
fn function_targets(
    targets: &mut Targets,
    scope: &Scope,
    merged: &[Merged],
    unit_targets: &[Option<usize>],
    top: &str,
) -> Vec<usize> {
    // C3-3: each target's sources made relative once, and the nearness of a target to a file
    // worked out once (a header's functions are many, and each was read by many units)
    let cmake_count = targets.list.len();
    let rel_sources: Vec<Vec<String>> = if targets.from_cmake {
        targets
            .list
            .iter()
            .map(|t| t.sources.iter().filter_map(|s| scope.relative(s)).collect())
            .collect()
    } else {
        Vec::new()
    };
    let mut header_owner: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::with_capacity(merged.len());
    for m in merged {
        let f = &m.def.file;
        if let Some(ts) = targets.by_file.get(f) {
            if let Some(t) = m
                .units
                .iter()
                .find_map(|&u| unit_targets[u].filter(|t| ts.contains(t)))
            {
                out.push(t);
                continue;
            }
            if let Some(&t) = ts.first() {
                out.push(t);
                continue;
            }
        }
        if !targets.from_cmake {
            let folder = top_folder(f, top);
            out.push(targets.ensure_folder_target(folder));
            continue;
        }
        if let Some(&t) = header_owner.get(f.as_str()) {
            out.push(t);
            continue;
        }
        let nearest = rel_sources
            .iter()
            .enumerate()
            .take(cmake_count)
            .filter(|(t, _)| targets.list[*t].kind != "INTERFACE_LIBRARY")
            .map(|(t, sources)| {
                let near = sources.iter().map(|s| shared_dirs(s, f)).max().unwrap_or(0);
                (near, std::cmp::Reverse(targets.list[t].name.as_str()), t)
            })
            .max();
        let owner = match nearest {
            Some((near, _, t)) if near > 0 => t,
            _ => targets.ensure_folder_target(top_folder(f, top)),
        };
        header_owner.insert(f.clone(), owner);
        out.push(owner);
    }
    out
}

/// The functions' ids: target::namespace::class::name; overloads get their parameter types,
/// then a repeated id the file, then #2, #3.
fn function_ids(merged: &[Merged], target_of: &[usize], targets: &Targets) -> Vec<String> {
    let base_ids: Vec<String> = merged
        .iter()
        .zip(target_of)
        .map(|(m, &t)| {
            let mut parts = vec![targets.list[t].name.clone()];
            parts.extend(m.def.scope.iter().cloned());
            parts.push(m.def.name.clone());
            parts.join("::")
        })
        .collect();
    let mut ids = base_ids.clone();
    let mut groups: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, b) in base_ids.iter().enumerate() {
        groups.entry(b.as_str()).or_default().push(i);
    }
    for list in groups.values() {
        if list.len() < 2 {
            continue;
        }
        let first = &merged[list[0]].def.params;
        if list.iter().any(|&i| &merged[i].def.params != first) {
            for &i in list {
                ids[i] = format!("{}{}", base_ids[i], merged[i].def.params);
            }
        }
    }
    let mut count: HashMap<String, usize> = HashMap::new();
    for id in &ids {
        *count.entry(id.clone()).or_default() += 1;
    }
    for (i, id) in ids.iter_mut().enumerate() {
        if count[id.as_str()] > 1 {
            *id = format!("{id}@{}", merged[i].def.file);
        }
    }
    let mut seen: HashMap<String, usize> = HashMap::new();
    for id in ids.iter_mut() {
        let n = seen.entry(id.clone()).or_default();
        *n += 1;
        if *n > 1 {
            *id = format!("{id}#{n}");
        }
    }
    ids
}

/// The merged functions and where they belong, which the steps after the ids look up.
struct Placed<'a> {
    merged: &'a [Merged],
    /// merged function → target
    target_of: &'a [usize],
    /// unit → representative target
    unit_targets: &'a [Option<usize>],
    /// unit → all owning targets of that compile variant
    unit_owners: &'a [Vec<usize>],
    ids: &'a [String],
    targets: &'a Targets,
}

/// Orders an edge's call sites by position and keeps one per position: the deepest in loops.
fn merge_call_sites(v: &mut Vec<CallSite>) {
    v.sort_by_key(|c| (c.line, c.col, std::cmp::Reverse(c.loop_depth)));
    v.dedup_by_key(|c| (c.line, c.col));
}

/// One edge out of a function before the edge list: where it goes and how.
struct Site {
    line: u32,
    at: Option<parse::At>,
    to: usize,
    kind: EdgeKind,
    inferred: bool,
    via: Option<String>,
    macro_name: Option<String>,
    loop_depth: u32,
}

/// The edges each function's calls make, per-edge context transition rules for specialized
/// templates, and how many graph functions call each with a plain `call` (what hubs count, as
/// Rust's do).
#[allow(clippy::type_complexity)]
fn direct_sites(
    p: &Placed,
    linked: &[BTreeSet<usize>],
    [bases, prod_bases]: [&HashMap<String, Vec<String>>; 2],
    c2: &tests_api::Found,
    tus: &[Tu],
    base_cleanups: &mut Vec<(usize, Site)>,
) -> (
    Vec<Vec<Site>>,
    Vec<u64>,
    HashMap<(usize, usize), Vec<EdgeContext>>,
) {
    let merged = p.merged;
    let mut by_usr: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, m) in merged.iter().enumerate() {
        by_usr.entry(m.def.usr.as_str()).or_default().push(i);
    }
    // tests' callers see every override; production's only those production units declare (C-1)
    let (descendants, prod_descendants) = (descendants(bases), descendants(prod_bases));
    let all_overrides = |usr: &str| descendants.get(usr).map_or(&[][..], Vec::as_slice);
    let prod_overrides = |usr: &str| prod_descendants.get(usr).map_or(&[][..], Vec::as_slice);
    let test = c2.test_units();
    let defined = (by_usr.iter())
        .filter(|(_, list)| list.iter().any(|&k| c2.graph(k)))
        .map(|(&usr, _)| usr);
    let origins = poly::Origins::solve(tus, test, defined, &prod_overrides);
    let args = |tests: bool| {
        let units = tus.iter().zip(test).filter(|&(_, &t)| tests || !t);
        tpl_inst::merged(units.map(|(tu, _)| &tu.tpl_inst))
    };
    let template_args = [args(false), args(true)];
    // the definition a call names; a header's is owned by the targets of the units reading it
    let owners = |i: usize| {
        let mut t: Vec<usize> = (merged[i].units.iter())
            .flat_map(|&u| p.unit_owners[u].iter().copied())
            .collect();
        if t.is_empty() {
            t.push(p.target_of[i]);
        }
        t
    };
    let pick = |usr: &str, from: usize, unit: usize| -> Option<usize> {
        let near = Near {
            file: Some(&merged[from].def.file),
            unit: Some(unit),
            target: p.unit_targets[unit],
        };
        let file = |i: usize| merged[i].def.file.as_str();
        let units = |i: usize| merged[i].units.as_slice();
        pick_definition(by_usr.get(usr)?, &near, linked, file, units, owners)
    };
    let mut out: Vec<Vec<Site>> = (0..merged.len()).map(|_| Vec::new()).collect();
    let mut call_sites = vec![0u64; merged.len()];
    for (from, m) in merged.iter().enumerate() {
        // a graph function's calls are those production units show; a test's, every one
        let graph = c2.graph(from);
        let overrides_of = |usr: &str| {
            if graph {
                prod_overrides(usr)
            } else {
                all_overrides(usr)
            }
        };
        for (c, unit) in &m.calls {
            if (graph && test[*unit])
                || c.inferred
                    && (c.pending.iter()).any(|p| template_args[usize::from(!graph)].excludes(p))
            {
                continue;
            }
            // a virtual call reaches the called method's own definition only when the object's
            // class does not override it: one more `dyn` among the overrides (C3-2)
            let overrides = if c.dynamic { overrides_of(&c.usr) } else { &[] };
            let receiver = c.recv_slot.as_ref();
            let narrowed =
                receiver.and_then(|r| origins.targets(&r.origin, &c.usr, overrides, &overrides_of));
            let static_class = receiver.and_then(|r| r.recv_class.as_deref());
            let admits = |target: &str| {
                narrowed.as_ref().is_none_or(|s| s.contains(target))
                    && (overrides.is_empty()
                        || static_class
                            .is_none_or(|c| origins.compatible(c, target, overrides_of(target))))
            };
            if let Some(to) = pick(&c.usr, from, *unit)
                && to != from
                && admits(&c.usr)
            {
                let dynamic = !overrides.is_empty();
                out[from].push(Site {
                    line: c.at.line,
                    at: Some(c.at),
                    to,
                    kind: if dynamic {
                        EdgeKind::Dyn
                    } else {
                        EdgeKind::Call
                    },
                    inferred: c.inferred || dynamic,
                    via: None,
                    macro_name: c.macro_name.clone(),
                    loop_depth: c.loop_depth,
                });
                // hubs count `call` edges, as Rust's do
                if !dynamic {
                    call_sites[to] += usize::from(c2.graph(from)) as u64;
                }
            }
            if c.dynamic {
                for &o in overrides {
                    if !admits(o) {
                        continue;
                    }
                    if let Some(to) = pick(o, from, *unit)
                        && to != from
                    {
                        out[from].push(Site {
                            line: c.at.line,
                            at: Some(c.at),
                            to,
                            kind: EdgeKind::Dyn,
                            inferred: true,
                            via: None,
                            macro_name: None,
                            loop_depth: c.loop_depth,
                        });
                    }
                }
            }
        }
        // Implicit scope-exit destructors for automatic-storage objects whose construction can
        // complete; a polymorphic handle's dispatches on the classes its slot receives.
        for (dtor, unit) in &m.implicit_dtors {
            if graph && test[*unit] {
                continue;
            }
            let overrides = if dtor.dynamic {
                overrides_of(&dtor.usr)
            } else {
                &[]
            };
            let narrowed = (dtor.recv_slot.as_ref())
                .and_then(|r| origins.targets(&r.origin, &dtor.usr, overrides, &overrides_of));
            let kind = if overrides.is_empty() {
                EdgeKind::Call
            } else {
                EdgeKind::Dyn
            };
            for usr in std::iter::once(dtor.usr.as_str()).chain(overrides.iter().copied()) {
                if narrowed.as_ref().is_some_and(|s| !s.contains(usr)) {
                    continue;
                }
                if let Some(to) = pick(usr, from, *unit)
                    && to != from
                {
                    let site = Site {
                        line: 0,
                        at: None,
                        to,
                        kind,
                        inferred: true,
                        via: Some("implicit dtor".to_string()),
                        macro_name: None,
                        loop_depth: 0,
                    };
                    if dtor.base_cleanup {
                        base_cleanups.push((from, site));
                    } else {
                        out[from].push(site);
                    }
                }
            }
        }
    }

    // Specialized template receiver bindings and per-caller call-context rules (RCA 6).
    let edge_ctxs = resolve_template_contexts(p, &pick, &prod_overrides, c2, &mut out);
    (out, call_sites, edge_ctxs)
}

/// Base method → the methods overriding it, directly or through others.
fn descendants(bases: &HashMap<String, Vec<String>>) -> HashMap<&str, Vec<&str>> {
    let mut overriders: HashMap<&str, Vec<&str>> = HashMap::new();
    for (m, list) in bases {
        for b in list {
            overriders.entry(b.as_str()).or_default().push(m.as_str());
        }
    }
    for v in overriders.values_mut() {
        v.sort_unstable();
        v.dedup();
    }
    let collect_overrides = |usr: &str| -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        let mut stack = vec![usr];
        let mut seen = HashSet::from([usr]);
        while let Some(u) = stack.pop() {
            for &o in overriders.get(u).into_iter().flatten() {
                if seen.insert(o) {
                    out.push(o);
                    stack.push(o);
                }
            }
        }
        out.sort_unstable();
        out
    };
    (overriders.keys())
        .map(|&usr| (usr, collect_overrides(usr)))
        .collect()
}

/// Resolves specialized template receiver method edges and builds `EdgeContext` transition rules
/// whenever a template has multiple distinct caller-dependent target sets.
fn resolve_template_contexts<'b>(
    p: &Placed,
    pick: &dyn Fn(&str, usize, usize) -> Option<usize>,
    all_overrides: &dyn Fn(&str) -> &'b [&'b str],
    c2: &tests_api::Found,
    out: &mut [Vec<Site>],
) -> HashMap<(usize, usize), Vec<EdgeContext>> {
    let merged = p.merged;
    // (caller, callee_tpl) -> binding keys entered by concrete call sites
    let mut caller_entries: BTreeMap<(usize, usize), BTreeSet<String>> = BTreeMap::new();
    // (tpl, binding_key) -> resolved direct method targets (target_idx, is_dyn)
    let mut tpl_targets: BTreeMap<(usize, String), BTreeSet<(usize, bool)>> = BTreeMap::new();
    // (from_tpl, from_key) -> forwarded (to_tpl, to_key)
    let mut tpl_forwards: BTreeMap<(usize, String), BTreeSet<(usize, String)>> = BTreeMap::new();
    // tpl -> all observed binding keys
    let mut tpl_keys: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();

    let resolve_targets =
        |owner: usize, unit: usize, targets: &[parse::TemplateTarget]| -> Vec<(usize, bool)> {
            let mut resolved = Vec::new();
            for t in targets {
                let overrides = if t.dynamic {
                    all_overrides(&t.usr)
                } else {
                    &[]
                };
                if let Some(to) = pick(&t.usr, owner, unit)
                    && to != owner
                    && c2.graph(to)
                {
                    resolved.push((to, !overrides.is_empty()));
                }
                if t.dynamic {
                    for &o in overrides {
                        if let Some(to) = pick(o, owner, unit)
                            && to != owner
                            && c2.graph(to)
                        {
                            resolved.push((to, true));
                        }
                    }
                }
            }
            resolved
        };

    for (caller, m) in merged.iter().enumerate() {
        if !c2.graph(caller) {
            continue;
        }
        for (tb, unit) in &m.template_bindings {
            // a binding only a test's instantiation shows is not production's (C-1)
            if c2.test_units()[*unit] {
                continue;
            }
            let Some(callee) = pick(&tb.callee_usr, caller, *unit) else {
                continue;
            };
            if callee == caller || !c2.graph(callee) {
                continue;
            }
            caller_entries
                .entry((caller, callee))
                .or_default()
                .insert(tb.binding_key.clone());
            tpl_keys
                .entry(callee)
                .or_default()
                .insert(tb.binding_key.clone());
            let entry = tpl_targets
                .entry((callee, tb.binding_key.clone()))
                .or_default();
            for item in resolve_targets(callee, *unit, &tb.targets) {
                entry.insert(item);
            }
            for step in &tb.steps {
                let Some(sf) = pick(&step.from_usr, caller, *unit) else {
                    continue;
                };
                let Some(st) = pick(&step.to_usr, caller, *unit) else {
                    continue;
                };
                if sf == st || !c2.graph(sf) || !c2.graph(st) {
                    continue;
                }
                tpl_keys
                    .entry(sf)
                    .or_default()
                    .insert(step.from_key.clone());
                tpl_keys.entry(st).or_default().insert(step.to_key.clone());
                tpl_forwards
                    .entry((sf, step.from_key.clone()))
                    .or_default()
                    .insert((st, step.to_key.clone()));
                let s_entry = tpl_targets.entry((st, step.to_key.clone())).or_default();
                for item in resolve_targets(st, *unit, &step.targets) {
                    s_entry.insert(item);
                }
            }
        }
    }

    if tpl_keys.is_empty() {
        return HashMap::new();
    }

    // Track plain non-inferred direct edges already on each template so we never guard an
    // unconditional call with a receiver-specialization context.
    let mut certain_edges: HashSet<(usize, usize)> = HashSet::new();
    for (from, sites) in out.iter().enumerate() {
        for s in sites {
            if s.kind == EdgeKind::Call && !s.inferred {
                certain_edges.insert((from, s.to));
            }
        }
    }

    // Emit resolved receiver method sites (and any forwarded template call sites if absent).
    let mut emitted_targets: HashSet<(usize, usize)> = HashSet::new();
    for (&(tpl, _), targets) in &tpl_targets {
        for &(to, is_dyn) in targets {
            if emitted_targets.insert((tpl, to)) {
                out[tpl].push(Site {
                    line: 0,
                    at: None,
                    to,
                    kind: if is_dyn {
                        EdgeKind::Dyn
                    } else {
                        EdgeKind::Call
                    },
                    inferred: true,
                    via: Some("template receiver".to_string()),
                    macro_name: None,
                    loop_depth: 0,
                });
            }
        }
    }
    for (&(sf, _), nexts) in &tpl_forwards {
        for &(st, _) in nexts {
            if !out[sf].iter().any(|s| s.to == st) {
                out[sf].push(Site {
                    line: 0,
                    at: None,
                    to: st,
                    kind: EdgeKind::Call,
                    inferred: true,
                    via: Some("template receiver".to_string()),
                    macro_name: None,
                    loop_depth: 0,
                });
            }
        }
    }

    // Compute transitive resolved target sets per `(tpl, key)` to decide which templates need
    // context differentiation.
    let mut reach_targets: BTreeMap<(usize, String), BTreeSet<usize>> = BTreeMap::new();
    for (&tpl, keys) in &tpl_keys {
        for k in keys {
            let set: BTreeSet<usize> = tpl_targets
                .get(&(tpl, k.clone()))
                .into_iter()
                .flatten()
                .map(|&(to, _)| to)
                .collect();
            reach_targets.insert((tpl, k.clone()), set);
        }
    }
    loop {
        let mut changed = false;
        for (src, nexts) in &tpl_forwards {
            let mut add = Vec::new();
            for next in nexts {
                if let Some(ns) = reach_targets.get(next) {
                    add.extend(ns.iter().copied());
                }
            }
            let cur = reach_targets.entry(src.clone()).or_default();
            for t in add {
                if cur.insert(t) {
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    // Assign deterministic context labels (`c0`, `c1`, ...) to templates whose callers produce at
    // least two distinct resolved target sets.
    let mut labels: BTreeMap<(usize, String), String> = BTreeMap::new();
    let mut useful_tpls: HashSet<usize> = HashSet::new();
    for (&tpl, keys) in &tpl_keys {
        let distinct: BTreeSet<&BTreeSet<usize>> = keys
            .iter()
            .filter_map(|k| reach_targets.get(&(tpl, k.clone())))
            .collect();
        if distinct.len() >= 2 {
            useful_tpls.insert(tpl);
            for (idx, k) in keys.iter().enumerate() {
                labels.insert((tpl, k.clone()), format!("c{idx}"));
            }
        }
    }
    if useful_tpls.is_empty() {
        return HashMap::new();
    }

    type CtxRule = (Option<String>, Option<String>);
    let mut rule_sets: BTreeMap<(usize, usize), BTreeSet<CtxRule>> = BTreeMap::new();

    // 1. Concrete caller -> specialized template edges (`from: None, to: Some(lbl)`).
    for (&(caller, callee), keys) in &caller_entries {
        if !useful_tpls.contains(&callee) {
            continue;
        }
        let set = rule_sets.entry((caller, callee)).or_default();
        for k in keys {
            if let Some(lbl) = labels.get(&(callee, k.clone())) {
                set.insert((None, Some(lbl.clone())));
            }
        }
    }

    // 2. Template -> forwarded template edges (`from: Some(lbl1), to: Some(lbl2)`).
    for ((sf, fk), nexts) in &tpl_forwards {
        let from_lbl = labels.get(&(*sf, fk.clone())).cloned();
        for (st, tk) in nexts {
            let to_lbl = labels.get(&(*st, tk.clone())).cloned();
            if from_lbl.is_some() || to_lbl.is_some() {
                rule_sets
                    .entry((*sf, *st))
                    .or_default()
                    .insert((from_lbl.clone(), to_lbl));
            }
        }
    }

    // 3. Specialized template -> resolved receiver method edges (`from: Some(lbl), to: None`).
    for ((tpl, k), targets) in &tpl_targets {
        let Some(lbl) = labels.get(&(*tpl, k.clone())) else {
            continue;
        };
        for &(to, _) in targets {
            if certain_edges.contains(&(*tpl, to)) {
                continue;
            }
            rule_sets
                .entry((*tpl, to))
                .or_default()
                .insert((Some(lbl.clone()), None));
        }
    }

    rule_sets
        .into_iter()
        .map(|(pair, set)| {
            let rules = set
                .into_iter()
                .map(|(from, to)| EdgeContext { from, to })
                .collect();
            (pair, rules)
        })
        .collect()
}

/// Emit and count each graph pair once. A spawn or channel takes precedence over a call.
fn edge_list(
    out: &[Vec<Site>],
    edge_ctxs: &HashMap<(usize, usize), Vec<EdgeContext>>,
    ids: &[String],
    c2: &tests_api::Found,
    report: &mut BuildReport,
) -> Vec<Edge> {
    let mut edges = Vec::new();
    for (from, list) in out.iter().enumerate() {
        if !c2.graph(from) {
            continue;
        }
        let mut done = HashSet::new();
        // a `call` written plainly somewhere is certain even when a template's dependent call to
        // the same function comes first (C3-2)
        let certain: HashSet<usize> = list
            .iter()
            .filter(|s| s.kind == EdgeKind::Call && !s.inferred)
            .map(|s| s.to)
            .collect();
        let concurrent: HashMap<_, _> = list
            .iter()
            .filter(|s| matches!(s.kind, EdgeKind::Spawn | EdgeKind::Chan))
            .rev()
            .map(|s| (s.to, s))
            .collect();
        let mut sites_by_to: HashMap<usize, Vec<CallSite>> = HashMap::new();
        let mut macro_by_to: HashMap<usize, (u32, u32, &str)> = HashMap::new();
        for s in list {
            if let Some(a) = s.at
                && a.line > 0
            {
                sites_by_to.entry(s.to).or_default().push(CallSite {
                    line: a.line,
                    col: (a.col > 0).then_some(a.col),
                    loop_depth: (s.loop_depth > 0).then_some(s.loop_depth),
                });
            }
            if s.kind == EdgeKind::Call
                && !s.inferred
                && let Some(name) = s.macro_name.as_deref()
            {
                let pos = s.at.map_or((u32::MAX, u32::MAX), |a| (a.line, a.col));
                macro_by_to
                    .entry(s.to)
                    .and_modify(|cur| {
                        if pos < (cur.0, cur.1) {
                            *cur = (pos.0, pos.1, name);
                        }
                    })
                    .or_insert((pos.0, pos.1, name));
            }
        }
        for v in sites_by_to.values_mut() {
            merge_call_sites(v);
        }
        for s in list {
            let s = if matches!(s.kind, EdgeKind::Call | EdgeKind::Dyn) {
                concurrent.get(&s.to).copied().unwrap_or(s)
            } else {
                s
            };
            if !c2.graph(s.to) || !done.insert(s.to) {
                continue;
            }
            let is_certain = s.kind == EdgeKind::Call && certain.contains(&s.to);
            let inferred = s.inferred && !is_certain;
            let mut via = if is_certain { None } else { s.via.clone() };
            if s.kind == EdgeKind::Call
                && !inferred
                && via.is_none()
                && let Some(&(_, _, name)) = macro_by_to.get(&s.to)
            {
                via = Some(format!("macro:{name}"));
            }
            let ctx = edge_ctxs.get(&(from, s.to)).cloned();
            let call_sites = sites_by_to.remove(&s.to).filter(|v| !v.is_empty());
            report.inferred_edges += usize::from(inferred);
            *report.edges.entry(s.kind.as_str().to_string()).or_default() += 1;
            edges.push(Edge {
                from: ids[from].clone(),
                to: ids[s.to].clone(),
                kind: s.kind,
                cond: None,
                via,
                conf: inferred.then_some(Confidence::Inferred),
                ctx,
                sites: call_sites,
                candidates: None,
            });
        }
    }
    edges
}

/// Populates `Edge.candidates` on final `dyn` edges after context pruning (A4).
/// Each `dyn` edge with recorded call sites gets the minimum number of `dyn` edges sharing
/// `(from, site)` across its sites; edges without call sites omit `candidates`.
fn populate_dyn_candidates(edges: &mut [Edge]) {
    let mut by_site: HashMap<(&str, u32, Option<u32>), u32> = HashMap::new();
    for e in edges.iter() {
        if e.kind != EdgeKind::Dyn {
            continue;
        }
        let Some(sites) = e.sites.as_deref() else {
            continue;
        };
        for s in sites {
            *by_site.entry((e.from.as_str(), s.line, s.col)).or_default() += 1;
        }
    }
    let counts: Vec<Option<u32>> = edges
        .iter()
        .map(|e| {
            if e.kind != EdgeKind::Dyn {
                return None;
            }
            let sites = e.sites.as_deref()?;
            sites
                .iter()
                .filter_map(|s| by_site.get(&(e.from.as_str(), s.line, s.col)).copied())
                .min()
        })
        .collect();
    for (e, c) in edges.iter_mut().zip(counts) {
        e.candidates = c;
    }
}

/// The fewest plain callers that make a function a hub: the top [`HUB_SHARE`] of the called
/// functions, at least [`HUB_MIN`].
fn hub_threshold(call_sites: &[u64]) -> u64 {
    let mut called: Vec<u64> = call_sites.iter().copied().filter(|&n| n > 0).collect();
    called.sort_unstable_by(|a, b| b.cmp(a));
    let top_n = (((called.len() as f64) * HUB_SHARE) as usize).max(1);
    called
        .get(top_n - 1)
        .or(called.last())
        .copied()
        .unwrap_or(0)
        .max(HUB_MIN)
}

/// The functions' names: `Class::method` or `function`; a name several functions show gets, as
/// far as each step tells them apart, its namespaces and its parameter types, and then its
/// target or its file.
fn display_names(p: &Placed) -> Vec<String> {
    let merged = p.merged;
    let short = |m: &Merged| {
        let mut parts: Vec<&str> = m.def.scope[m.def.namespaces.min(m.def.scope.len())..]
            .iter()
            .map(String::as_str)
            .collect();
        parts.push(&m.def.name);
        parts.join("::")
    };
    let mut names: Vec<String> = merged.iter().map(short).collect();
    type Step<'a> = &'a dyn Fn(usize, &str) -> String;
    let steps: [Step; 2] = [
        &|i, _| {
            let d = &merged[i].def;
            let mut parts = d.scope.clone();
            parts.push(d.name.clone());
            parts.join("::")
        },
        &|i, n| format!("{n}{}", merged[i].def.params),
    ];
    for step in steps {
        let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, n) in names.iter().enumerate() {
            groups.entry(n.clone()).or_default().push(i);
        }
        for list in groups.into_values().filter(|l| l.len() > 1) {
            let next: Vec<String> = list.iter().map(|&i| step(i, &names[i])).collect();
            if next.iter().any(|n| n != &next[0]) {
                for (&i, n) in list.iter().zip(next) {
                    names[i] = n;
                }
            }
        }
    }
    // still the same: the target when each is in another, else the file
    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, n) in names.iter().enumerate() {
        groups.entry(n.clone()).or_default().push(i);
    }
    for list in groups.into_values().filter(|l| l.len() > 1) {
        let mut t: Vec<usize> = list.iter().map(|&i| p.target_of[i]).collect();
        t.sort_unstable();
        t.dedup();
        let by_target = t.len() == list.len();
        for &i in &list {
            let tail = if by_target {
                p.targets.list[p.target_of[i]].name.as_str()
            } else {
                merged[i].def.file.as_str()
            };
            names[i] = format!("{} ({tail})", names[i]);
        }
    }
    names
}

/// Fills the edges from the compiled IR; returns the unresolved places (`file`, `line`) whose
/// line the IR resolved to a repository function.
#[allow(clippy::too_many_arguments)]
fn merge_mono_ir<'a>(
    tus: &mut [Tu],
    p: &Placed<'a>,
    linked: &[BTreeSet<usize>],
    codes: &[String],
    names: &[String],
    c2: &tests_api::Found,
    out: &mut [Vec<Site>],
    indirect: &[indirect::Found],
    unresolved_at: &IndexMap<String, usize>,
) -> HashSet<(&'a str, u32)> {
    use atlas_extract::mono_ir::{DebugIndex, Lang, Scan, contract_units, contract_units_filtered};

    // each unresolved place in the graph functions around it: (function, line)
    let mut by_file = HashMap::<&str, Vec<usize>>::new();
    for i in (0..p.merged.len()).filter(|&i| c2.graph(i)) {
        by_file.entry(&p.merged[i].def.file).or_default().push(i);
    }
    let places: Vec<(usize, u32)> = unresolved_at
        .keys()
        .filter_map(|u| label_at(u))
        .flat_map(|(file, line)| {
            let around = by_file.get(file).map_or(&[][..], Vec::as_slice);
            around.iter().filter_map(move |&i| {
                let d = &p.merged[i].def;
                (d.start.line <= line && line <= d.end.line).then_some((i, line))
            })
        })
        .collect();
    let debug: Vec<_> = tus
        .iter()
        .map(|tu| tu.ir.as_ref().is_some_and(|ir| ir.has_body_debug()))
        .collect();
    // production's IR only (C-1): a function is covered when production units define it, each
    // with its body's debug lines
    let test = c2.test_units();
    let covered = |from: usize| {
        let mut prod = p.merged[from]
            .units
            .iter()
            .filter(|&&u| !test[u])
            .peekable();
        prod.peek().is_some() && prod.all(|&u| debug[u])
    };
    let mut prod_file_counts: HashMap<&str, usize> = HashMap::new();
    for (u, tu) in tus.iter().enumerate() {
        if !test[u] {
            *prod_file_counts.entry(tu.file.as_str()).or_default() += 1;
        }
    }
    let multi_files: HashSet<String> = prod_file_counts
        .into_iter()
        .filter(|&(_, n)| n > 1)
        .map(|(f, _)| f.to_string())
        .collect();
    let unit_irs: Vec<(usize, String, atlas_extract::mono_ir::UnitIr)> = tus
        .iter_mut()
        .enumerate()
        .filter_map(|(u, tu)| {
            let ir = tu.ir.take().filter(|_| !test[u])?;
            Some((u, tu.file.clone(), ir))
        })
        .collect();
    let scan = if unit_irs.is_empty() {
        None
    } else {
        let kept_fns: Vec<usize> = (0..p.merged.len()).filter(|&i| c2.graph(i)).collect();
        let mut index = DebugIndex::new_cpp(kept_fns.iter().map(|&i| {
            let m = &p.merged[i];
            (
                m.def.file.as_str(),
                m.def.start.line,
                p.ids[i].as_str(),
                names[i].as_str(),
                codes[i].as_str(),
            )
        }));
        index.register_cpp_body_lines(kept_fns.iter().enumerate().filter_map(|(id, &i)| {
            let m = &p.merged[i];
            let body = m.def.body_line?;
            Some((
                m.def.file.as_str(),
                m.def.start.line,
                body,
                names[i].as_str(),
                id,
            ))
        }));
        let mut ord_of = HashMap::<usize, usize>::with_capacity(kept_fns.len());
        for (id, &i) in kept_fns.iter().enumerate() {
            ord_of.insert(i, id);
            index.track_trait_lines(
                out[i]
                    .iter()
                    .filter(|s| s.inferred && s.line != 0)
                    .map(|s| (id, s.line)),
            );
        }
        index.track_trait_lines(
            places
                .iter()
                .filter_map(|&(i, line)| Some((*ord_of.get(&i)?, line))),
        );
        if multi_files.is_empty() {
            let irs: Vec<_> = unit_irs.into_iter().map(|(_, _, ir)| ir).collect();
            Some(contract_units(&irs, &index, Lang::Cpp))
        } else {
            let meta: Vec<(usize, String)> =
                unit_irs.iter().map(|(u, f, _)| (*u, f.clone())).collect();
            let irs: Vec<_> = unit_irs.into_iter().map(|(_, _, ir)| ir).collect();
            let parts = contract_units_filtered(&irs, &index, Lang::Cpp, |idx, fn_ord| {
                let (u, ref tu_file) = meta[idx];
                let i = kept_fns[fn_ord];
                let m = &p.merged[i];
                if !multi_files.contains(m.def.file.as_str()) {
                    return true;
                }
                if m.def.file == *tu_file {
                    m.units.contains(&u)
                } else {
                    p.unit_owners[u]
                        .iter()
                        .any(|&t| linked.get(t).is_some_and(|l| l.contains(&p.target_of[i])))
                }
            });
            let mut merged_scan: Option<Scan> = None;
            for part in parts {
                let Some(acc) = merged_scan.as_mut() else {
                    merged_scan = Some(part);
                    continue;
                };
                acc.pairs.extend(part.pairs);
                for (id, lines) in part.call_sites {
                    let dest = acc.call_sites.entry(id).or_default();
                    for (line, site) in lines {
                        let entry = dest.entry(line).or_default();
                        entry.targets.extend(site.targets);
                        entry.incomplete |= site.incomplete;
                    }
                }
                for id in part.defined_ids {
                    let part_dead = part.dead_nrvo.get(&id);
                    if acc.defined_ids.insert(id.clone()) {
                        if let Some(dead) = part_dead {
                            acc.dead_nrvo.insert(id, dead.clone());
                        }
                    } else if let Some(existing) = acc.dead_nrvo.get_mut(&id) {
                        match part_dead {
                            Some(dead) => existing.retain(|t| dead.contains(t)),
                            None => existing.clear(),
                        }
                    }
                }
            }
            merged_scan
        }
    };
    let dead_dtor = |scan: &atlas_extract::mono_ir::Scan, from: usize, to: usize| {
        scan.dead_nrvo
            .get(&p.ids[from])
            .is_some_and(|targets| targets.contains(&p.ids[to]))
            && covered(from)
    };
    if let Some(scan) = &scan {
        for (from, sites) in out.iter_mut().enumerate() {
            if !covered(from) {
                continue;
            }
            let lines = scan.call_sites.get(&p.ids[from]);
            sites.retain(|site| {
                let to = &p.ids[site.to];
                // a virtual destructor dispatch is no call the IR shows
                if site.via.as_deref() == Some("implicit dtor") {
                    return site.kind == EdgeKind::Dyn || !dead_dtor(scan, from, site.to);
                }
                !site.inferred
                    || site.via.is_some()
                    || !scan.defined_ids.contains(to)
                    || lines
                        .and_then(|l| l.get(&site.line))
                        .is_none_or(|s| s.incomplete || s.targets.contains(to))
            });
        }
    }
    // Preserve existing AST and indirect call kinds before filling gaps from Mono-IR.
    for e in indirect {
        out[e.from].push(Site {
            line: e.at.map_or(0, |a| a.line),
            at: e.at,
            to: e.to,
            kind: e.kind,
            inferred: e.inferred,
            via: e.via.clone(),
            macro_name: None,
            loop_depth: 0,
        });
    }
    let Some(scan) = scan else {
        return HashSet::new();
    };
    let recovered = places
        .into_iter()
        .filter(|&(i, line)| {
            let lines = scan.call_sites.get(&p.ids[i]);
            lines
                .and_then(|l| l.get(&line))
                .is_some_and(|s| !s.targets.is_empty())
        })
        .map(|(i, line)| (p.merged[i].def.file.as_str(), line))
        .collect();
    let ids: HashMap<_, _> = p
        .ids
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();
    let mut existing: HashSet<_> = out
        .iter()
        .enumerate()
        .flat_map(|(from, sites)| sites.iter().map(move |site| (from, site.to)))
        .collect();
    // The direct evidence wins for a missing pair reachable through both kinds of path.
    // Suppress `-O0` cleanup destructors for automatic locals whose constructor provably throws.
    for direct in [true, false] {
        for pair in scan.pairs.iter().filter(|pair| pair.direct == direct) {
            let (from, to) = (ids[pair.from.as_str()], ids[pair.to.as_str()]);
            if p.merged[to].def.kind == FnKind::Destructor
                && (p.merged[from]
                    .def
                    .dead_dtors
                    .contains(&p.merged[to].def.usr)
                    || dead_dtor(&scan, from, to))
            {
                continue;
            }
            if existing.insert((from, to)) {
                out[from].push(Site {
                    line: 0,
                    at: None,
                    to,
                    kind: EdgeKind::Call,
                    inferred: !direct,
                    via: (!direct).then(|| "mono".to_string()),
                    macro_name: None,
                    loop_depth: 0,
                });
            }
        }
    }
    recovered
}

/// The graph functions' records, with their code moved in; summaries, templates, hubs and files
/// counted in the report.
#[allow(clippy::too_many_arguments)]
fn function_records(
    p: &Placed,
    scope: &Scope,
    codes: Vec<String>,
    names: &[String],
    call_sites: &[u64],
    recovered: &HashSet<(&str, u32)>,
    unresolved_indirect: &HashMap<usize, u32>,
    unit_bad: &[bool],
    c2: &tests_api::Found,
    report: &mut BuildReport,
) -> Vec<Function> {
    let mut functions = Vec::with_capacity(p.merged.len());
    let mut files = HashSet::new();
    for (i, (m, code)) in p.merged.iter().zip(codes).enumerate() {
        if !c2.graph(i) {
            continue;
        }
        let d = &m.def;
        files.insert(d.file.as_str());
        let comment = d
            .comment
            .as_deref()
            .and_then(|c| extract_meta::clean_summary(c, scope.summary_labels.as_deref()));
        let summary = comment
            .as_deref()
            .and_then(atlas_extract::source::first_sentence);
        let doc = comment
            .as_deref()
            .and_then(atlas_extract::source::first_paragraph);
        report.summary_missing += usize::from(summary.is_none());
        report.template_functions += usize::from(d.template);
        let hub = (call_sites[i] >= report.hub_threshold).then_some(Hub {
            callers: call_sites[i],
        });
        if hub.is_some() {
            report.hubs.push(p.ids[i].clone());
        }
        let mut uniq_unres: Vec<parse::At> = d.unresolved_at.clone();
        uniq_unres.sort_unstable();
        uniq_unres.dedup();
        let unresolved_calls = uniq_unres
            .into_iter()
            .filter(|at| !recovered.contains(&(d.file.as_str(), at.line)))
            .count() as u32;
        let indirect_calls = unresolved_indirect.get(&i).copied().unwrap_or(0);
        let end_line = (d.end.line >= d.start.line).then_some(d.end.line);
        let meta = extract_meta::meta_of(d);
        let partial = (!m.units.is_empty() && m.units.iter().all(|&u| unit_bad[u])).then_some(true);
        functions.push(Function {
            id: p.ids[i].clone(),
            symbol: Some(d.usr.clone()),
            krate: p.targets.list[p.target_of[i]].name.clone(),
            name: names[i].clone(),
            file: d.file.clone(),
            line: d.start.line,
            summary,
            keywords: None,
            doc,
            hash: atlas_model::hash::body_hash(&code),
            code,
            hub,
            note: None,
            lib_trait: None,
            end_line,
            unresolved_calls: Some(unresolved_calls),
            indirect_calls: Some(indirect_calls),
            meta,
            partial,
            sem_hash: None,
            sem_lines: d.sem_lines,
            dep_hash: None,
            signature: None,
            metrics: None,
        });
    }
    report.files = files.len();
    functions
}

/// 16 hex digits of the SHA-256 of `lines` joined by newlines.
fn hex16(lines: &[String]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(lines.join("\n").as_bytes());
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// A function's `semHash` (C5): the one its clean units agree on (else all its units), or a hash
/// of the distinct ones in sorted order, so the units' arrival order does not show.
fn sem_hash_of(m: &Merged) -> Option<String> {
    let chosen = if m.clean_sem_hashes.is_empty() {
        &m.all_sem_hashes
    } else {
        &m.clean_sem_hashes
    };
    match chosen.len() {
        0 => None,
        1 => chosen.first().cloned(),
        _ => Some(hex16(&chosen.iter().cloned().collect::<Vec<_>>())),
    }
}

/// `Atlas.refs` (C1): the symbols the graph functions refer to, sorted by (kind, symbol, file,
/// line, name), and each function's uses of them by symbol.
fn ref_index(
    merged: &[Merged],
    ids: &[String],
    graph: &dyn Fn(usize) -> bool,
    syms: &[parse::RawRefSymbol],
) -> Option<RefIndex> {
    let kept = || merged.iter().enumerate().filter(|(i, _)| graph(*i));
    let used: BTreeSet<u32> = kept()
        .flat_map(|(_, m)| m.refs.keys().map(|k| k.0))
        .filter(|&s| (s as usize) < syms.len())
        .collect();
    let mut used: Vec<u32> = used.into_iter().collect();
    used.sort_by_key(|&s| {
        let r = &syms[s as usize];
        (r.kind.as_str(), &r.symbol, &r.file, r.line, &r.name)
    });
    let mut new_of = vec![None; syms.len()];
    for (n, &s) in used.iter().enumerate() {
        new_of[s as usize] = Some(n as u32);
    }
    let mut by_fn = BTreeMap::new();
    for (i, m) in kept() {
        // `m.refs` is in (symbol, line) order: each symbol's lines come sorted and once
        let mut uses: BTreeMap<u32, RefUse> = BTreeMap::new();
        for (&(s, line), &access) in &m.refs {
            let Some(sym) = new_of.get(s as usize).copied().flatten() else {
                continue;
            };
            let u = uses.entry(sym).or_insert(RefUse {
                sym,
                access: 0,
                lines: Vec::new(),
            });
            u.access |= access;
            u.lines.push(line);
        }
        if !uses.is_empty() {
            by_fn.insert(ids[i].clone(), uses.into_values().collect());
        }
    }
    let symbols = (used.iter().map(|&s| &syms[s as usize]))
        .map(|r| RefSymbol {
            symbol: r.symbol.clone(),
            name: r.name.clone(),
            kind: r.kind,
            file: r.file.clone(),
            line: r.line,
        })
        .collect();
    (!by_fn.is_empty()).then_some(RefIndex { symbols, by_fn })
}

/// Each function's `depHash` (C5): its outgoing edges as (kind, callee USR, name, parameters) and
/// the non-call symbols it refers to as (kind, symbol, signature), both sorted and once.
fn dep_hashes(
    merged: &[Merged],
    ids: &[String],
    edges: &[Edge],
    syms: &[parse::RawRefSymbol],
) -> Vec<String> {
    let by_id: HashMap<&str, usize> = (ids.iter().enumerate())
        .map(|(i, id)| (id.as_str(), i))
        .collect();
    let mut callees = vec![BTreeSet::new(); merged.len()];
    for e in edges {
        let Some(&from) = by_id.get(e.from.as_str()) else {
            continue;
        };
        let kind = e.kind.as_str();
        callees[from].insert(match by_id.get(e.to.as_str()) {
            Some(&to) => {
                let d = &merged[to].def;
                format!("{kind}\t{}\t{}\t{}", d.usr, d.name, d.params)
            }
            None => format!("{kind}\t{}", e.to),
        });
    }
    (merged.iter().zip(callees))
        .map(|(m, callees)| {
            let refs: BTreeSet<String> = (m.refs.keys())
                .filter_map(|k| syms.get(k.0 as usize))
                .map(|r| format!("{}\t{}\t{}", r.kind.as_str(), r.symbol, r.sig))
                .collect();
            let mut lines: Vec<String> = callees.into_iter().collect();
            lines.push("--refs".into());
            lines.extend(refs);
            hex16(&lines)
        })
        .collect()
}

/// One command per graph `main`, named after its executable target, else its top folder when
/// that has one `main`, else its file; and (main, program name) for the CLI commands.
fn program_commands(p: &Placed, c2: &tests_api::Found) -> (Vec<Command>, Vec<(usize, String)>) {
    let mains: Vec<usize> = p
        .merged
        .iter()
        .enumerate()
        .filter(|(i, m)| {
            m.def.name == "main"
                && m.def.scope.is_empty()
                && m.def.kind == FnKind::Function
                && c2.graph(*i)
        })
        .map(|(i, _)| i)
        .collect();
    let mut per_target: HashMap<usize, usize> = HashMap::new();
    for &i in &mains {
        *per_target.entry(p.target_of[i]).or_default() += 1;
    }
    let mut commands: Vec<Command> = Vec::new();
    let mut bins: Vec<(usize, String)> = Vec::new();
    for &i in &mains {
        let d = &p.merged[i].def;
        let t = &p.targets.list[p.target_of[i]];
        // the program's name: its executable target's, else its file's (`src/ninja.cc` → ninja),
        // or the folder's for a `main.c` (`app/main.cpp` → app). The label and the CLI paths
        // (C2-3) both start with it (C3-2)
        let path = Path::new(&d.file);
        let stem = path
            .file_stem()
            .map_or_else(|| d.file.clone(), |s| s.to_string_lossy().into_owned());
        let file_name = match path.parent().and_then(|p| p.file_name()) {
            Some(dir) if stem == "main" => dir.to_string_lossy().into_owned(),
            _ => stem,
        };
        let one = per_target[&p.target_of[i]] == 1;
        let label = if t.executable && one {
            t.name.clone()
        } else {
            file_name
        };
        let program = label.clone();
        bins.push((i, program));
        let mut id = format!("bin:{label}");
        if commands.iter().any(|c| c.id == id) {
            id = format!("{id}@{}", d.file);
        }
        commands.push(Command {
            id,
            group: "실행 파일".into(),
            verb: "BIN".into(),
            label,
            root: p.ids[i].clone(),
            desc: None,
            reg: Some(format!("{}:{}", d.file, d.start.line)),
        });
    }
    (commands, bins)
}

/// What the commands step reads besides [`Placed`].
struct CommandInput<'a> {
    config: &'a Config,
    linked: &'a [BTreeSet<usize>],
    tus: &'a [Tu],
    names: &'a [String],
    functions: &'a [Function],
    c2: &'a tests_api::Found,
    ind: indirect::Resolved,
}

/// The commands: programs, tests and API (C2-2), routes and gRPC services (C2-4, whose edges join
/// `edges`), CLI commands (C2-3), timers (C2-1) and atlas.toml's, each id once; their reports
/// in `report`.
fn build_commands(
    p: &Placed,
    i: CommandInput,
    edges: &mut Vec<Edge>,
    report: &mut BuildReport,
) -> Vec<Command> {
    let (merged, ids, c2) = (p.merged, p.ids, i.c2);
    let (mut commands, bins) = program_commands(p, c2);
    let summary_of = |k: usize| {
        merged[k]
            .def
            .comment
            .as_deref()
            .and_then(doc_comment)
            .and_then(|c| atlas_extract::source::first_sentence(&c))
    };
    commands.extend(c2.commands(ids, merged, &summary_of));
    report.tests_api = c2.report.clone();
    // routes and gRPC services (C2-4); routes in test programs (C2-2) are not entry points
    let test_targets: HashSet<String> = c2.report.test_targets.iter().cloned().collect();
    let found = {
        let names: Vec<Option<String>> = p
            .unit_targets
            .iter()
            .map(|t| t.map(|t| p.targets.list[t].name.clone()))
            .collect();
        let per_unit: Vec<&http::TuHttp> = i.tus.iter().map(|t| &t.http).collect();
        http::finish(
            &per_unit,
            &http::Context {
                functions: i.functions,
                unit_targets: &names,
                test_targets: &test_targets,
            },
        )
    };
    commands.extend(found.commands);
    for e in found.edges {
        report.inferred_edges += 1;
        *report.edges.entry(e.kind.as_str().to_string()).or_default() += 1;
        edges.push(e);
    }
    report.adapters.add_http(found.report);
    let cli = cli::commands(
        &cli::Graph {
            ids,
            keys: merged.iter().map(|m| cli::FnRef::of(&m.def)).collect(),
            units: merged.iter().map(|m| m.units.as_slice()).collect(),
            target_of: p.target_of,
            linked: i.linked,
            bins: &bins,
            summaries: (0..merged.len()).map(summary_of).collect(),
            graph: (0..merged.len()).map(|k| c2.graph(k)).collect(),
        },
        i.tus,
    );
    commands.extend(cli.commands);
    report.adapters.add_cli(cli.report);
    commands.extend(indirect::commands(
        &i.ind.timers,
        ids,
        i.names,
        &summary_of,
        &|k| c2.graph(k),
    ));
    report.indirect = i.ind.report;
    let fn_ids: HashSet<&str> = i.functions.iter().map(|f| f.id.as_str()).collect();
    for c in i.config.commands() {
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

/// The data from the gathered units. `read` gives a repository file by its relative path.
#[allow(clippy::too_many_arguments)]
fn assemble(
    o: &Options,
    scope: &Scope,
    mut targets: Targets,
    project: &tests_api::Project,
    units: &[(String, Unit)],
    gathered: Gather,
    read: &dyn Fn(&str) -> Option<String>,
    snapshot: Option<SnapshotMeta>,
) -> (
    Atlas,
    tcl_bridge::ResolvedTclBridge,
    py_bridge::ResolvedPyBridge,
    BuildReport,
) {
    let mut laps = Laps::new("assemble");
    let top = o.repo.name.clone();
    // 1. definitions: merged as the units came (`Gather`)
    let Gather {
        report,
        sites,
        unresolved_at,
        mut merged,
        bases,
        mut tus,
        unit_bad,
        unit_owners,
        groups,
        witnesses,
        base_groups,
        ref_symbols,
        ..
    } = gathered;
    let unit_targets: Vec<Option<usize>> = unit_owners.iter().map(|o| o.first().copied()).collect();
    let mut report = BuildReport {
        translation_units: units.len(),
        targets_from: targets.from.into(),
        ..report
    };
    const IR_SKIPPED_KEPT: usize = 50;
    let mut collected = HashSet::<usize>::new();
    for (tu, target) in tus.iter().zip(&unit_targets) {
        if tu.ir.is_some() {
            report.units_with_ir += 1;
            report.ir_eligible_units += 1;
            collected.extend(target);
        } else if let Some(err) = &tu.ir_error {
            report.ir_eligible_units += 1;
            report.ir_error_count += 1;
            if report.ir_errors.len() < ERRORS_KEPT {
                report.ir_errors.push(format!("{}: {err}", tu.file));
            }
            if report.ir_skipped.len() < IR_SKIPPED_KEPT {
                report.ir_skipped.push(IrSkipped {
                    unit: tu.file.clone(),
                    reason: format!("ir_error: {err}"),
                });
            }
        } else if tu.ir_skipped {
            report.ir_eligible_units += 1;
            report.ir_skipped_for_errors += 1;
            if report.ir_skipped.len() < IR_SKIPPED_KEPT {
                let reason = if tu.missing_include {
                    "missing_include"
                } else if tu.error_count > 0 {
                    "ast_errors"
                } else {
                    "skipped"
                };
                report.ir_skipped.push(IrSkipped {
                    unit: tu.file.clone(),
                    reason: reason.into(),
                });
            }
        } else if let Some(fail) = &tu.failed {
            report.ir_eligible_units += 1;
            report.ir_skipped_for_errors += 1;
            if report.ir_skipped.len() < IR_SKIPPED_KEPT {
                report.ir_skipped.push(IrSkipped {
                    unit: tu.file.clone(),
                    reason: format!("parse_failed: {fail}"),
                });
            }
        }
    }
    report.targets_collected = collected.len();
    report.ir_complete = !scope.no_ir
        && report.ir_error_count == 0
        && report.ir_skipped_for_errors == 0
        && report.failed_units.is_empty()
        && report.units_with_errors == 0;
    let lang = if tus.iter().all(|t| t.c) { "c" } else { "cpp" };
    report.lang = lang.into();
    let (codes, kept) = cut_code(&mut merged, read);
    laps.lap("code");
    // 2. targets
    let target_of = function_targets(&mut targets, scope, &merged, &unit_targets, &top);
    let targets = &targets;
    laps.lap("targets");
    // tests and the code only tests use leave the graph (C2-2)
    let mut c2 = tests_api::Found::new(&tests_api::Input {
        config: o.config,
        project,
        targets,
        unit_owners: &unit_owners,
        tus: &tus,
        merged: &merged,
        target_of: &target_of,
    });
    let prod_bases = production_first(
        &mut merged,
        (witnesses, &kept),
        &groups,
        c2.test_units(),
        &bases,
        &base_groups,
    );
    laps.lap("tests_api");
    // 3. ids
    let ids = function_ids(&merged, &target_of, targets);
    let placed = Placed {
        merged: &merged,
        target_of: &target_of,
        unit_targets: &unit_targets,
        unit_owners: &unit_owners,
        ids: &ids,
        targets,
    };
    laps.lap("ids");
    // 4. edges; indirect edges after the direct ones: edge_list selects the representative kind
    let linked = targets.linked();
    let mut base_cleanups = Vec::new();
    let (mut out, call_sites, edge_ctxs) = direct_sites(
        &placed,
        &linked,
        [&bases, &prod_bases],
        &c2,
        &tus,
        &mut base_cleanups,
    );
    laps.lap("edges");
    member_ptr::bind(&mut tus, c2.test_units());
    let ind = indirect::resolve(
        &tus,
        &indirect::Graph {
            defs: merged
                .iter()
                .zip(&target_of)
                .map(|(m, &t)| (m.def.usr.as_str(), m.def.file.as_str(), m.def.start.line, t))
                .collect(),
            def_units: merged.iter().map(|m| m.units.as_slice()).collect(),
            unit_targets: &unit_targets,
            linked: &linked,
            bases: &prod_bases,
            test_units: c2.test_units(),
        },
    );
    laps.lap("indirect");
    let names = display_names(&placed);
    laps.lap("names");
    let recovered = merge_mono_ir(
        &mut tus,
        &placed,
        &linked,
        &codes,
        &names,
        &c2,
        &mut out,
        &ind.edges,
        &unresolved_at,
    );
    // a test's calls through values stay for its entries (`Found::tests`), out of the graph
    for e in ind.test_edges.iter().filter(|e| !c2.graph(e.from)) {
        out[e.from].push(Site {
            line: e.at.map_or(0, |a| a.line),
            at: e.at,
            to: e.to,
            kind: e.kind,
            inferred: e.inferred,
            via: e.via.clone(),
            macro_name: None,
            loop_depth: 0,
        });
    }
    report_sites(&mut report, &sites, unresolved_at, &recovered);
    // Partial IR may lack the base destructor definition. Keep compiler evidence first.
    for (from, site) in base_cleanups {
        if !out[from].iter().any(|existing| existing.to == site.to) {
            out[from].push(site);
        }
    }
    laps.lap("mono_ir");
    let mut edges = edge_list(&out, &edge_ctxs, &ids, &c2, &mut report);
    let adj: Vec<Vec<usize>> = out
        .iter()
        .map(|l| l.iter().map(|s| s.to).collect())
        .collect();
    let mut tests = c2.tests(&adj, &ids, targets);
    laps.lap("edge_list_tests");
    // 5. hubs and names
    report.hub_threshold = hub_threshold(&call_sites);
    // 6. records
    let mut functions = function_records(
        &placed,
        scope,
        codes,
        &names,
        &call_sites,
        &recovered,
        &ind.unresolved_by_owner,
        &unit_bad,
        &c2,
        &mut report,
    );
    let unit_target =
        |unit: usize| unit_targets[unit].map(|target| targets.list[target].name.as_str());
    let tcl = tcl_bridge::resolve(&tus, &functions, unit_target);
    let py = py_bridge::resolve(&tus, &functions, unit_target);
    laps.lap("records");
    // 7. commands
    let commands = build_commands(
        &placed,
        CommandInput {
            config: o.config,
            linked: &linked,
            tus: &tus,
            names: &names,
            functions: &functions,
            c2: &c2,
            ind,
        },
        &mut edges,
        &mut report,
    );
    context::apply(
        &placed,
        &tus,
        c2.test_units(),
        &prod_bases,
        &commands,
        &mut tests,
        &mut edges,
        &out,
        &mut report,
    );
    populate_dyn_candidates(&mut edges);
    // C1, C5: the reference index and the hashes, once the edges are final
    let refs = ref_index(&merged, &ids, &|i| c2.graph(i), &ref_symbols);
    let dep = dep_hashes(&merged, &ids, &edges, &ref_symbols);
    let graph_fns = (0..merged.len()).filter(|&i| c2.graph(i));
    for (f, i) in functions.iter_mut().zip(graph_fns) {
        f.sem_hash = sem_hash_of(&merged[i]);
        f.dep_hash = Some(dep[i].clone());
    }
    let used: HashSet<&str> = functions.iter().map(|f| f.krate.as_str()).collect();
    let crates: Vec<Crate> = targets
        .list
        .iter()
        .filter(|t| used.contains(t.name.as_str()))
        .map(|t| Crate {
            id: t.name.clone(),
            name: t.name.clone(),
        })
        .collect();
    report.targets = crates.len();
    report.functions = functions.len();
    report.inferred_edge_ratio = ratio(report.inferred_edges, edges.len());
    report.commands = commands.len();
    let cfg = o.config;
    let atlas = Atlas {
        schema: atlas_model::SCHEMA.into(),
        repo: repo_record(&o.repo, cfg, lang),
        index: None,
        snapshot,
        compile_config: compile_config_of(units),
        surfaces: None,
        refs,
        no_code: None,
        crates,
        base: Base {
            test_coverage: None,
            commit: o.commit.clone(),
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
    laps.lap("commands");
    let history = atlas_model::History::new(&atlas);
    let u = atlas_engine::View::new(history.snapshot(0)).unreached();
    report.unreached = u.library.len() + u.under_library.len() + u.nowhere.len();
    laps.lap("unreached");
    // the build's own data is freed on another thread while the caller goes on with the result
    std::thread::spawn(move || {
        drop((
            tus,
            merged,
            bases,
            prod_bases,
            unit_targets,
            target_of,
            c2,
            ids,
            out,
            edge_ctxs,
            names,
            adj,
            call_sites,
        ))
    });
    (atlas, tcl, py, report)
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
        s.push_str(&format!(
            "파싱하지 못한 번역 단위 {}: {}\n",
            r.failed_units.len(),
            r.failed_units.join("; ")
        ));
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
    use super::*;

    #[test]
    fn worker_meta_line_round_trips_and_is_not_a_result() {
        let meta = WorkerMeta {
            worker_peak_rss_bytes: 123_456_789,
        };
        let line = serde_json::to_string(&meta).unwrap();
        assert_eq!(line, r#"{"workerPeakRssBytes":123456789}"#);
        assert_eq!(worker_meta_line(&format!("{line}\n")), Some(123_456_789));
        assert_eq!(worker_meta_line(""), None);
        let tu = serde_json::to_string(&Tu::default()).unwrap();
        assert_eq!(worker_meta_line(&tu), None);
        let peak = parse_proc_status_vmhwm("VmPeak:\t 9 kB\nVmHWM:\t    2048 kB\n");
        assert_eq!(peak, Some(2048 * 1024));
        assert_eq!(
            current_peak_rss_bytes().is_some(),
            cfg!(target_os = "linux")
        );
    }

    #[test]
    fn comments_lose_their_markers() {
        assert_eq!(comment_text("/// The area.\n/// More."), "The area.\nMore.");
        assert_eq!(
            comment_text("/**\n * Runs it.\n *\n * Then.\n */"),
            "Runs it.\n\nThen."
        );
        assert_eq!(comment_text("// Prints."), "Prints.");
        assert_eq!(comment_text("/* Runs the tool. */"), "Runs the tool.");
        assert_eq!(doc_comment("/** @page Ex Read it. */"), None);
        assert_eq!(
            doc_comment("/// \\brief Reads it."),
            Some("Reads it.".into())
        );
        assert_eq!(doc_comment("//"), None);
    }

    #[test]
    fn unresolved_labels_name_their_place() {
        assert_eq!(label_at("a/b.h:82 T::kName"), Some(("a/b.h", 82)));
        assert_eq!(label_at("my dir/b.h:7 new Foo"), Some(("my dir/b.h", 7)));
        assert_eq!(label_at("C:/x/b.h:103 103:7"), Some(("C:/x/b.h", 103)));
        assert_eq!(label_at(":5 f"), Some(("", 5)));
    }

    #[test]
    fn definitions_are_cut_and_dedented() {
        let src = "namespace a {\n    int f(int x) {\n        return x;\n    }\n    int g() { return 1; }  // c\n}\n";
        let at = |line, col| parse::At { line, col };
        assert_eq!(
            cut(src, at(2, 5), at(4, 6)).as_deref(),
            Some("int f(int x) {\n    return x;\n}")
        );
        assert_eq!(
            cut(src, at(5, 5), at(5, 26)).as_deref(),
            Some("int g() { return 1; }")
        );
        assert_eq!(cut(src, at(9, 1), at(9, 2)), None);
    }

    #[test]
    fn a_header_near_no_sources_uses_its_top_folder() {
        let root = std::env::temp_dir();
        let target = |name: &str, executable, source: &str| compdb::Target {
            name: name.into(),
            executable,
            sources: vec![root.join(source)],
            ..Default::default()
        };
        let mut targets = Targets {
            list: vec![
                target("a_bin", true, "tools/a.cc"),
                target("y_lib", false, "util/y.cc"),
                target("z_lib", false, "src/z.cc"),
            ],
            from_cmake: true,
            from: "cmake",
            by_file: [("tools/a.cc", 0), ("util/y.cc", 1), ("src/z.cc", 2)]
                .into_iter()
                .map(|(f, t)| (f.to_string(), vec![t]))
                .collect(),
        };
        let at = parse::At { line: 1, col: 1 };
        let def = Def {
            usr: "c:@F@f#".into(),
            kind: FnKind::Function,
            template: false,
            scope: Vec::new(),
            namespaces: 0,
            name: "f".into(),
            params: "()".into(),
            file: "include/pub.h".into(),
            start: at,
            end: at,
            body_line: None,
            internal: false,
            comment: None,
            overrides: Vec::new(),
            calls: Vec::new(),
            implicit_dtors: Vec::new(),
            dead_dtors: Vec::new(),
            template_bindings: Vec::new(),
            qualifiers: Vec::new(),
            access: None,
            decl_site: None,
            override_refs: Vec::new(),
            unresolved_at: Vec::new(),
            refs: Vec::new(),
            sem_hash: None,
            sem_lines: None,
        };
        // read by the program's unit, the first library's one and two of the second library's
        let merged = [Merged {
            def,
            units: vec![0, 1, 2, 3],
            calls: Vec::new(),
            implicit_dtors: Vec::new(),
            template_bindings: Vec::new(),
            refs: BTreeMap::new(),
            clean_sem_hashes: BTreeSet::new(),
            all_sem_hashes: BTreeSet::new(),
        }];
        let scope = Scope {
            root: root.clone(),
            ..Scope::default()
        };
        let units = [Some(0), Some(1), Some(2), Some(2)];
        let got = function_targets(&mut targets, &scope, &merged, &units, "top");
        assert_eq!(targets.list[got[0]].name, "include");
    }

    #[test]
    fn listed_header_keeps_cmake_owner_and_multi_variant_splits_target() {
        let root = PathBuf::from("/repo");
        let target = |name: &str, executable: bool, src: &str| compdb::Target {
            name: name.into(),
            executable,
            kind: if executable {
                "EXECUTABLE"
            } else {
                "STATIC_LIBRARY"
            }
            .into(),
            sources: vec![root.join(src)],
            ..Default::default()
        };
        let mut targets = Targets {
            list: vec![
                target("cli", true, "src/cli/main.c"),
                target("util", false, "src/util/alloc.h"),
                target("prod_a", false, "src/shared.cpp"),
                target("prod_b", false, "src/shared.cpp"),
            ],
            from_cmake: true,
            from: "cmake",
            by_file: [
                ("src/cli/main.c", vec![0]),
                ("src/util/alloc.h", vec![1]),
                ("src/shared.cpp", vec![2, 3]),
            ]
            .into_iter()
            .map(|(f, ts)| (f.to_string(), ts))
            .collect(),
        };
        let mk_def = |usr: &str, file: &str, name: &str| Def {
            usr: usr.into(),
            kind: FnKind::Function,
            template: false,
            scope: Vec::new(),
            namespaces: 0,
            name: name.into(),
            params: "()".into(),
            file: file.into(),
            start: parse::At { line: 1, col: 1 },
            end: parse::At { line: 1, col: 1 },
            body_line: None,
            internal: true,
            comment: None,
            overrides: Vec::new(),
            calls: Vec::new(),
            implicit_dtors: Vec::new(),
            dead_dtors: Vec::new(),
            template_bindings: Vec::new(),
            qualifiers: Vec::new(),
            access: None,
            decl_site: None,
            override_refs: Vec::new(),
            unresolved_at: Vec::new(),
            refs: Vec::new(),
            sem_hash: None,
            sem_lines: None,
        };
        let merged = [
            // Header listed under `util`, compiled in `cli`'s TU: must stay `util`, not `cli`.
            Merged {
                def: mk_def("c:@F@git__free", "src/util/alloc.h", "git__free"),
                units: vec![0],
                calls: Vec::new(),
                implicit_dtors: Vec::new(),
                template_bindings: Vec::new(),
                refs: BTreeMap::new(),
                clean_sem_hashes: BTreeSet::new(),
                all_sem_hashes: BTreeSet::new(),
            },
            // Multi-variant primary source listed under both `prod_a` and `prod_b`: follows unit.
            Merged {
                def: mk_def("c:@F@run", "src/shared.cpp", "run"),
                units: vec![1],
                calls: Vec::new(),
                implicit_dtors: Vec::new(),
                template_bindings: Vec::new(),
                refs: BTreeMap::new(),
                clean_sem_hashes: BTreeSet::new(),
                all_sem_hashes: BTreeSet::new(),
            },
            Merged {
                def: mk_def("c:@F@run", "src/shared.cpp", "run"),
                units: vec![2],
                calls: Vec::new(),
                implicit_dtors: Vec::new(),
                template_bindings: Vec::new(),
                refs: BTreeMap::new(),
                clean_sem_hashes: BTreeSet::new(),
                all_sem_hashes: BTreeSet::new(),
            },
        ];
        let scope = Scope {
            root,
            ..Scope::default()
        };
        let units = [Some(0), Some(2), Some(3)];
        let got = function_targets(&mut targets, &scope, &merged, &units, "top");
        assert_eq!(targets.list[got[0]].name, "util");
        assert_eq!(targets.list[got[1]].name, "prod_a");
        assert_eq!(targets.list[got[2]].name, "prod_b");
    }

    #[test]
    fn folders_and_paths() {
        assert_eq!(shared_dirs("a/b/c.h", "a/b/d.cpp"), 2);
        assert_eq!(shared_dirs("a/c.h", "b/d.cpp"), 0);
        assert_eq!(top_folder("src/x.c", "r"), "src");
        assert_eq!(top_folder("x.c", "r"), "r");
    }

    #[test]
    fn compile_config_is_deterministic_from_args_only() {
        let mk = |file: &str, args: &[&str]| {
            (
                file.to_string(),
                Unit {
                    file: PathBuf::from(file),
                    dir: PathBuf::from("/repo"),
                    args: args.iter().map(|s| s.to_string()).collect(),
                    outputs: Vec::new(),
                },
            )
        };
        let u1 = mk(
            "a.cpp",
            &[
                "clang++",
                "--target=x86_64-linux-gnu",
                "-std=c++20",
                "-DCOMMON=1",
                "-DVER=2",
                "-DONLY_A",
            ],
        );
        let u2 = mk(
            "b.c",
            &[
                "clang",
                "-target",
                "x86_64-linux-gnu",
                "-std=c11",
                "-DCOMMON",
                "-DVER=2",
                "-DONLY_B",
                "-UONLY_A",
            ],
        );
        let fwd = compile_config_of(&[u1.clone(), u2.clone()]).unwrap();
        let rev = compile_config_of(&[u2, u1]).unwrap();
        assert_eq!(fwd, rev);
        assert_eq!(fwd.target.as_deref(), Some("x86_64-linux-gnu"));
        assert_eq!(
            fwd.stds.as_deref(),
            Some(&["c++20".to_string(), "c11".to_string()][..])
        );
        assert_eq!(
            fwd.defines.as_deref(),
            Some(&["COMMON".to_string(), "VER=2".to_string()][..])
        );
        assert_eq!(fwd.define_sets, Some(2));
    }

    #[test]
    fn merge_call_sites_keeps_the_deepest_loop_at_a_position() {
        let site = |line, col, loop_depth| CallSite {
            line,
            col: Some(col),
            loop_depth,
        };
        let mut v = vec![
            site(7, 5, Some(1)),
            site(3, 9, None),
            site(7, 5, Some(2)),
            site(7, 5, None),
            site(3, 9, None),
        ];
        merge_call_sites(&mut v);
        assert_eq!(v, vec![site(3, 9, None), site(7, 5, Some(2))]);
    }

    #[test]
    fn populate_dyn_candidates_uses_min_across_sites_and_skips_siteless() {
        let mk_edge = |from: &str, to: &str, kind: EdgeKind, sites: Option<Vec<CallSite>>| Edge {
            from: from.into(),
            to: to.into(),
            kind,
            cond: None,
            via: None,
            conf: Some(Confidence::Inferred),
            ctx: None,
            sites,
            candidates: None,
        };
        let site = |line, col| CallSite {
            line,
            col: Some(col),
            loop_depth: None,
        };
        let mut edges = vec![
            // site (10, 5) has 2 dyn targets (A, B); site (20, 5) has 3 dyn targets (A, B, C)
            mk_edge(
                "f",
                "A",
                EdgeKind::Dyn,
                Some(vec![site(10, 5), site(20, 5)]),
            ),
            mk_edge(
                "f",
                "B",
                EdgeKind::Dyn,
                Some(vec![site(10, 5), site(20, 5)]),
            ),
            mk_edge("f", "C", EdgeKind::Dyn, Some(vec![site(20, 5)])),
            // siteless dyn edge (e.g., implicit dtor) must omit candidates
            mk_edge("f", "D", EdgeKind::Dyn, None),
            // call edge at same site must not inflate dyn count or get candidates
            mk_edge("f", "E", EdgeKind::Call, Some(vec![site(10, 5)])),
        ];
        populate_dyn_candidates(&mut edges);
        assert_eq!(edges[0].candidates, Some(2));
        assert_eq!(edges[1].candidates, Some(2));
        assert_eq!(edges[2].candidates, Some(3));
        assert_eq!(edges[3].candidates, None);
        assert_eq!(edges[4].candidates, None);
    }

    #[test]
    fn gather_merge_keeps_refs_union_and_order_independent_sem_hashes() {
        use atlas_model::schema::RefKind;
        let mk_def = |refs: Vec<parse::RawRefUse>, sem_hash: &str| Def {
            usr: "c:@F@hdr_fn#".into(),
            kind: FnKind::Function,
            template: false,
            scope: vec![],
            namespaces: 0,
            name: "hdr_fn".into(),
            params: "()".into(),
            file: "inc/hdr.h".into(),
            start: parse::At { line: 5, col: 1 },
            end: parse::At { line: 10, col: 1 },
            body_line: Some(5),
            internal: false,
            comment: None,
            overrides: vec![],
            calls: vec![],
            implicit_dtors: vec![],
            dead_dtors: vec![],
            template_bindings: vec![],
            qualifiers: vec![],
            access: None,
            decl_site: None,
            override_refs: vec![],
            unresolved_at: vec![],
            refs,
            sem_hash: Some(sem_hash.into()),
            sem_lines: None,
        };
        let sym_a = parse::RawRefSymbol {
            symbol: "c:@g_a".into(),
            name: "g_a".into(),
            kind: RefKind::Global,
            file: "inc/hdr.h".into(),
            line: 1,
            sig: "int".into(),
        };
        let sym_b = parse::RawRefSymbol {
            symbol: "c:@g_b".into(),
            name: "g_b".into(),
            kind: RefKind::Global,
            file: "inc/hdr.h".into(),
            line: 2,
            sig: "int".into(),
        };
        let tu1 = Tu {
            file: "src/a.cc".into(),
            ref_symbols: vec![sym_a.clone()],
            defs: vec![mk_def(
                vec![parse::RawRefUse {
                    sym: 0,
                    access: 1,
                    line: 7,
                }],
                "aaaa1111bbbb2222",
            )],
            ..Tu::default()
        };
        let tu2 = Tu {
            file: "src/b.cc".into(),
            ref_symbols: vec![sym_b.clone(), sym_a.clone()],
            defs: vec![mk_def(
                vec![
                    parse::RawRefUse {
                        sym: 1,
                        access: 2,
                        line: 7,
                    },
                    parse::RawRefUse {
                        sym: 0,
                        access: 1,
                        line: 8,
                    },
                ],
                "cccc3333dddd4444",
            )],
            ..Tu::default()
        };
        let mut g = Gather::new(vec![vec![0], vec![0]], vec![0, 0], HashSet::new());
        g.add(tu1);
        g.add(tu2);
        assert_eq!(g.ref_symbols.len(), 2);
        assert_eq!(g.merged.len(), 1);
        let m = &g.merged[0];
        // sym_a at line 7 was read (1) in tu1 and written (2) in tu2 -> OR'd to 3
        assert_eq!(m.refs.get(&(0, 7)), Some(&3));
        // sym_b at line 8 was remapped from local 0 -> global 1
        assert_eq!(m.refs.get(&(1, 8)), Some(&1));
        assert_eq!(
            m.clean_sem_hashes.iter().cloned().collect::<Vec<_>>(),
            vec!["aaaa1111bbbb2222", "cccc3333dddd4444"]
        );
    }

    #[test]
    fn refs_sem_hash_and_dep_hash_do_not_depend_on_unit_order() {
        use atlas_model::schema::RefKind;
        // each unit counts its own active lines: here, as many as it has references
        let def = |name: &str, line: u32, refs: Vec<(u32, u8, u32)>, sem: &str| Def {
            sem_lines: Some(refs.len() as u32),
            usr: format!("c:@F@{name}#"),
            kind: FnKind::Function,
            template: false,
            scope: vec![],
            namespaces: 0,
            name: name.into(),
            params: "()".into(),
            file: "inc/hdr.h".into(),
            start: parse::At { line, col: 1 },
            end: parse::At {
                line: line + 5,
                col: 1,
            },
            body_line: Some(line),
            internal: false,
            comment: None,
            overrides: vec![],
            calls: vec![],
            implicit_dtors: vec![],
            dead_dtors: vec![],
            template_bindings: vec![],
            qualifiers: vec![],
            access: None,
            decl_site: None,
            override_refs: vec![],
            unresolved_at: vec![],
            refs: (refs.into_iter())
                .map(|(sym, access, line)| parse::RawRefUse { sym, access, line })
                .collect(),
            sem_hash: Some(sem.into()),
        };
        let sym = |name: &str, kind: RefKind, line: u32, sig: &str| parse::RawRefSymbol {
            symbol: format!("c:@{name}"),
            name: name.into(),
            kind,
            file: "inc/hdr.h".into(),
            line,
            sig: sig.into(),
        };
        let (g_a, g_b) = (
            sym("g_a", RefKind::Global, 1, "int"),
            sym("g_b", RefKind::Global, 2, ""),
        );
        let ty = sym("T", RefKind::Type, 3, "struct");
        // one header's f and g seen by three units, each with its own symbol numbers
        let units = || {
            vec![
                Tu {
                    file: "src/a.cc".into(),
                    ref_symbols: vec![g_a.clone(), ty.clone()],
                    defs: vec![
                        def("f", 10, vec![(0, 1, 12), (1, 0, 11)], "aaaa"),
                        def("g", 20, vec![], "gggg"),
                    ],
                    ..Tu::default()
                },
                Tu {
                    file: "src/b.cc".into(),
                    ref_symbols: vec![ty.clone(), g_b.clone(), g_a.clone()],
                    defs: vec![
                        def("g", 20, vec![(1, 2, 22)], "gggg"),
                        def("f", 10, vec![(2, 2, 12), (2, 1, 13), (0, 0, 11)], "bbbb"),
                    ],
                    ..Tu::default()
                },
                Tu {
                    file: "src/c.cc".into(),
                    ref_symbols: vec![sym("g_b", RefKind::Global, 2, "long")],
                    defs: vec![def("g", 20, vec![(0, 1, 23)], "gggg")],
                    ..Tu::default()
                },
            ]
        };
        let built = |order: [usize; 3]| {
            let mut g = Gather::new(vec![vec![0]; 3], vec![0; 3], HashSet::new());
            let mut tus: Vec<Option<Tu>> = units().into_iter().map(Some).collect();
            for u in order {
                g.add(tus[u].take().expect("each unit once"));
            }
            let ids: Vec<String> = g.merged.iter().map(|m| m.def.name.clone()).collect();
            let edge: Edge =
                serde_json::from_value(serde_json::json!({"from": "f", "to": "g", "kind": "call"}))
                    .expect("an edge");
            let refs = ref_index(&g.merged, &ids, &|_| true, &g.ref_symbols);
            let dep = dep_hashes(&g.merged, &ids, &[edge], &g.ref_symbols);
            let hashes: BTreeMap<String, (Option<String>, String)> = (g.merged.iter().zip(dep))
                .map(|(m, dep)| (m.def.name.clone(), (sem_hash_of(m), dep)))
                .collect();
            let lines: BTreeMap<String, Option<u32>> = (g.merged.iter())
                .map(|m| (m.def.name.clone(), m.def.sem_lines))
                .collect();
            (serde_json::to_string(&refs).expect("json"), hashes, lines)
        };
        let first = built([0, 1, 2]);
        assert_eq!(first, built([2, 1, 0]));
        assert_eq!(first, built([1, 2, 0]));
        let (refs, hashes, lines) = first;
        // the most active lines any unit saw
        assert_eq!((lines["f"], lines["g"]), (Some(3), Some(1)));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&refs).expect("json"),
            serde_json::json!({
                "symbols": [
                    {"symbol": "c:@g_a", "name": "g_a", "kind": "global", "file": "inc/hdr.h", "line": 1},
                    {"symbol": "c:@g_b", "name": "g_b", "kind": "global", "file": "inc/hdr.h", "line": 2},
                    {"symbol": "c:@T", "name": "T", "kind": "type", "file": "inc/hdr.h", "line": 3},
                ],
                "byFn": {
                    "f": [{"sym": 0, "access": 3, "lines": [12, 13]}, {"sym": 2, "lines": [11]}],
                    "g": [{"sym": 1, "access": 3, "lines": [22, 23]}],
                },
            })
        );
        // f's units disagree: a hash of both; g's agree: theirs. Every function has a depHash
        assert_eq!(hashes["f"].0, Some(hex16(&["aaaa".into(), "bbbb".into()])));
        assert_eq!(hashes["g"].0.as_deref(), Some("gggg"));
        assert!(hashes.values().all(|(_, dep)| dep.len() == 16));
        assert_ne!(hashes["f"].1, hashes["g"].1);
    }
}
