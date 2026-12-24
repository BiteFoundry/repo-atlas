use super::{BuildArgs, build, chart, format::*, load_config, merge, run_build};
use crate::output_guard::{StagedSet, check_cdb};
use anyhow::Context;
use atlas_common::par;
use atlas_cpp::progress::{ProgressSink, Span};
use atlas_model::validate::validate_atlas_skip_body_hashes;
use std::io::Write;
use std::path::{Path, PathBuf};

/// When libclang does not load from where clang-sys looks but is in a folder
/// `atlas_cpp::libclang::extra_dir` knows (`PATH` and Program Files on Windows, Homebrew on macOS),
/// runs this same command again with `LIBCLANG_PATH` set to it and ends with its exit code: a
/// process cannot set its own environment without unsafe code, and the worker processes inherit
/// it (docs/OS-SUPPORT.md).
pub(super) fn rerun_with_found_libclang() -> anyhow::Result<()> {
    let found = if let Some(bundled) = atlas_cpp::libclang::bundled_dir() {
        bundled
    } else {
        if atlas_cpp::libclang_available().is_ok() {
            return Ok(());
        }
        let Some(found) = atlas_cpp::libclang::extra_dir() else {
            return Ok(());
        };
        found
    };
    let status = std::process::Command::new(std::env::current_exe().context("실행 파일 경로")?)
        .args(std::env::args_os().skip(1))
        .env("LIBCLANG_PATH", &found)
        .status()
        .with_context(|| format!("LIBCLANG_PATH={}로 다시 실행 실패", found.display()))?;
    std::process::exit(status.code().unwrap_or(2));
}

/// One C/C++ snapshot with its Tcl, Python and TS bridges merged in: what `build` writes and
/// `update` compares. The bridges that apply are built side by side and merged in a fixed order.
pub(super) fn cpp_snapshot(
    options: &atlas_cpp::Options,
    extra: &atlas_cpp::Extra,
) -> anyhow::Result<atlas_cpp::Built> {
    let (dir, exclude) = (&options.dir, &options.config.exclude);
    let mut b = atlas_cpp::build_with(options, extra)?;
    let span = Span::start(extra.progress, "bridges");
    let bridge_start = std::time::Instant::now();
    let mut laps = atlas_cpp::Laps::new("cpp_build");
    let ran_bridge = !b.tcl.is_empty() || !b.py.is_empty() || merge::can_bridge_ts(&b.atlas);
    let ((tcl, py), ts) = build_bridges(options, &b);
    if let Some(tcl) = tcl {
        let tcl = tcl?;
        merge::merge_tcl(&mut b, &tcl);
        merge::ensure_cpp_tcl_commands(&mut b, &tcl.export);
    }
    merge::apply_cpp_surfaces(&mut b);
    if let Some(py) = py {
        merge::merge_py(&mut b, py?);
    }
    match ts {
        Some(ts) => merge::merge_ts(&mut b.atlas, ts?),
        // a Python HTTP API merged above can still let the TS bridge apply
        None => merge::build_and_merge_ts(&mut b.atlas, dir, exclude)?,
    }
    laps.lap("bridges");
    span.end();
    if ran_bridge {
        b.times
            .push(("브리지", bridge_start.elapsed().as_secs_f64()));
    }
    b.report.functions = b.atlas.base.functions.len();
    if b.report.commands != b.atlas.base.commands.len() {
        b.report.cpp_commands = Some(b.report.commands);
        b.report.commands = b.atlas.base.commands.len();
    }
    Ok(b)
}

type Bridges = (
    (
        Option<anyhow::Result<atlas_tcl::Built>>,
        Option<anyhow::Result<atlas_py::Built>>,
    ),
    Option<anyhow::Result<atlas_ts::Built>>,
);

/// The Tcl, Python and TS graphs that can connect to `b`, each on its own thread.
fn build_bridges(options: &atlas_cpp::Options, b: &atlas_cpp::Built) -> Bridges {
    let (dir, exclude) = (&options.dir, &options.config.exclude);
    let test_globs = options
        .config
        .tcl
        .as_ref()
        .map(|t| t.test_globs.clone())
        .unwrap_or_default();
    let tcl = tcl_can_bridge(&b.tcl, &test_globs).then(|| atlas_tcl::Options {
        dir: dir.clone(),
        repo: options.repo.clone(),
        commit: options.commit.clone(),
        exclude: exclude.clone(),
        test_globs,
    });
    let py = python_can_bridge(&b.py, dir, options.config).then(|| atlas_py::Options {
        dir: dir.clone(),
        repo: options.repo.clone(),
        commit: options.commit.clone(),
        exclude: exclude.clone(),
    });
    let ts = merge::can_bridge_ts(&b.atlas);
    // Only one active bridge needs no cross-bridge wrapper threads and keeps its own `par::map`.
    if usize::from(tcl.is_some()) + usize::from(py.is_some()) + usize::from(ts) <= 1 {
        return (
            (
                tcl.map(|o| atlas_tcl::build(&o)),
                py.map(|o| atlas_py::build(&o)),
            ),
            ts.then(|| merge::build_ts(&b.atlas, dir, exclude)),
        );
    }
    par::both(
        || {
            par::both(
                || tcl.map(|o| par::run_sequential(|| atlas_tcl::build(&o))),
                || py.map(|o| par::run_sequential(|| atlas_py::build(&o))),
            )
        },
        || ts.then(|| par::run_sequential(|| merge::build_ts(&b.atlas, dir, exclude))),
    )
}

/// Whether a Tcl graph can join the C/C++ one: through a command, an eval or a test script. The
/// app_var and message surfaces need none of it, they come from the C/C++ facts alone.
fn tcl_can_bridge(tcl: &atlas_cpp::tcl_bridge::ResolvedTclBridge, test_globs: &[String]) -> bool {
    !tcl.commands.is_empty() || !tcl.evals.is_empty() || (!test_globs.is_empty() && !tcl.is_empty())
}

/// What a Python file must name for ctypes to load a library (any of them will do).
const CTYPES: [&str; 7] = [
    "ctypes", "CDLL", "WinDLL", "OleDLL", "PyDLL", "cdll", "windll",
];

/// Whether a Python graph can join the C/C++ one: C exports alone are reached only through
/// ctypes, so then only when a Python file names it.
fn python_can_bridge(
    py: &atlas_cpp::py_bridge::ResolvedPyBridge,
    dir: &Path,
    config: &atlas_common::config::Config,
) -> bool {
    !py.bindings.is_empty()
        || !py.embeds.is_empty()
        || (!py.c_exports.is_empty() && names_ctypes(dir, "", config))
}

/// Whether a `.py` file that `atlas_py` reads under `root`/`rel` names ctypes; what cannot be
/// read counts as naming it.
fn names_ctypes(root: &Path, rel: &str, config: &atlas_common::config::Config) -> bool {
    // the folders atlas_py::parse::discover skips
    const SKIPPED: [&str; 7] = [
        ".git",
        ".venv",
        "venv",
        "__pycache__",
        "build",
        "dist",
        "node_modules",
    ];
    let Ok(entries) = std::fs::read_dir(root.join(rel)) else {
        return true;
    };
    entries.into_iter().any(|entry| {
        let Ok(entry) = entry else {
            return true;
        };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let path = format!("{rel}{name}");
        if config.excluded(&path) || SKIPPED.contains(&name.as_ref()) {
            return false;
        }
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => names_ctypes(root, &format!("{path}/"), config),
            Ok(kind) if kind.is_file() && path.ends_with(".py") => std::fs::read(entry.path())
                .map_or(true, |text| {
                    let text = String::from_utf8_lossy(&text);
                    CTYPES.iter().any(|n| text.contains(n))
                }),
            Ok(_) => false,
            Err(_) => true,
        }
    })
}

fn history_range(
    commits: Option<String>,
    last: Option<usize>,
    append: &Option<PathBuf>,
    to: &Option<String>,
    use_bin_cache: bool,
) -> Result<Option<atlas_cpp::history::Range>, Failure> {
    let range = match (commits, last, append) {
        (Some(_), Some(_), _) => {
            return Err(Failure::Other(anyhow::anyhow!(
                "--commits와 --last는 함께 쓸 수 없음"
            )));
        }
        (Some(r), None, None) => Some(atlas_cpp::history::Range::Commits(r)),
        (None, Some(n), None) => Some(atlas_cpp::history::Range::Last(n)),
        (None, None, Some(path)) => {
            let data = read_checked_with_cache(path, use_bin_cache)?;
            if !data.repo.lang().is_c_family() {
                return Err(Failure::Other(anyhow::anyhow!(
                    "{}는 Rust 데이터임. C/C++ 데이터에만 이어 붙임",
                    path.display()
                )));
            }
            Some(atlas_cpp::history::Range::Append {
                data: Box::new(data),
                to: to.clone(),
            })
        }
        (None, None, None) => None,
        _ => {
            return Err(Failure::Other(anyhow::anyhow!(
                "--append는 --commits, --last와 함께 쓸 수 없음"
            )));
        }
    };
    if range.is_none() && to.is_some() {
        return Err(Failure::Other(anyhow::anyhow!(
            "--to는 --append와 함께만 씀"
        )));
    }
    Ok(range)
}

/// `build` of a C/C++ repository (docs/PLAN-cpp.md, BUILD-GUIDE 2.8).
pub(super) fn build_cpp(
    dir: &Path,
    mut args: BuildArgs,
    shard: Option<(usize, usize)>,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    check_cpp_options(&args)?;
    let config = load_config(dir, args.config.as_deref())?;
    let writes_atlas =
        shard.is_none() && args.shard_queue.is_none() && !args.pch_warm && !args.estimate;
    check_cdb(
        dir,
        args.compile_commands.as_deref(),
        &config,
        &[
            writes_atlas.then(|| args.output()),
            args.report.as_deref(),
            args.diagnostics_out.as_deref(),
            args.cost_profile_out.as_deref(),
            args.shard_gather_out.as_deref(),
            args.progress_jsonl.as_deref(),
        ],
    )?;
    let (progress, overwrite) = (args.progress_jsonl.take(), args.overwrite);
    if args.estimate {
        return run_build::with_progress(progress.as_deref(), overwrite, "cpp", |progress| {
            let span = Span::start(progress, "estimate");
            run_estimate(dir, args, &config, stdout)?;
            span.end();
            Ok(())
        });
    }
    // it may build in another process and not return: the progress file is the builder's to open
    rerun_with_found_libclang()?;
    run_build::with_progress(progress.as_deref(), overwrite, "cpp", |progress| {
        build_checked(dir, args, &config, shard, progress, stdout)
    })
}

fn build_checked(
    dir: &Path,
    mut args: BuildArgs,
    config: &atlas_common::config::Config,
    shard: Option<(usize, usize)>,
    progress: Option<&ProgressSink>,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let name = match args.name.take() {
        Some(n) => n,
        None => std::path::absolute(dir)
            .context("폴더 경로")?
            .file_name()
            .map_or_else(|| "repo".into(), |n| n.to_string_lossy().into_owned()),
    };
    let commit = run_build::head_commit_if(dir, args.cpp.no_git);
    let jobs = args.jobs.map_or_else(
        || std::thread::available_parallelism().map_or(1, |n| n.get().min(16)),
        usize::from,
    );
    let worker = spawn_worker()?;
    let options = atlas_cpp::Options {
        dir: dir.to_path_buf(),
        compile_commands: args.compile_commands.take(),
        jobs,
        worker: Some(&worker),
        repo: atlas_model::schema::Repo {
            name,
            badge: None,
            example: None,
            version: None,
            lang: None,
            library: (args.library || config.repo.library).then_some(true),
        },
        commit,
        config,
    };
    let cache = if args.no_cache {
        None
    } else {
        atlas_cpp::libclang_available().map_err(|e| anyhow::anyhow!(e))?;
        Some(match args.cache_dir.take() {
            Some(d) => atlas_cpp::cache::Cache::open(&d)?,
            None => atlas_cpp::cache::Cache::open_default()?,
        })
    };
    index_cpp(options, args, cache.as_ref(), shard, progress, stdout)
}

fn run_estimate(
    dir: &Path,
    mut args: BuildArgs,
    config: &atlas_common::config::Config,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let name = match args.name.take() {
        Some(n) => n,
        None => std::path::absolute(dir)
            .context("폴더 경로")?
            .file_name()
            .map_or_else(|| "repo".into(), |n| n.to_string_lossy().into_owned()),
    };
    let commit = run_build::head_commit_if(dir, args.cpp.no_git);
    let jobs = args.jobs.map_or_else(
        || std::thread::available_parallelism().map_or(1, |n| n.get().min(16)),
        usize::from,
    );
    let options = atlas_cpp::Options {
        dir: dir.to_path_buf(),
        compile_commands: args.compile_commands.take(),
        jobs,
        worker: None,
        repo: atlas_model::schema::Repo {
            name,
            badge: None,
            example: None,
            version: None,
            lang: None,
            library: (args.library || config.repo.library).then_some(true),
        },
        commit,
        config,
    };
    // Probe cache metadata only when an explicit cache directory already exists and libclang is
    // loadable in this environment; never fail --estimate for a missing libclang.
    let cache = if !args.no_cache
        && let Some(d) = args.cache_dir.as_deref()
        && d.is_dir()
        && atlas_cpp::libclang_available().is_ok()
    {
        atlas_cpp::cache::Cache::open(d).ok()
    } else {
        None
    };
    let mut staged = StagedSet::default();
    let cost_profile_out = (args.cost_profile_out.as_deref())
        .map(|dest| staged.reserve(dest))
        .transpose()?;
    let extra = atlas_cpp::Extra {
        cost_profiles: args.cost_profile,
        cost_profile_out,
        ..cpp_extra(args.cpp, cache.as_ref(), None)
    };
    let est = atlas_cpp::estimate_cpp(&options, &extra)?;
    if let Some(path) = args.report.as_deref() {
        write_json(path, &est, false, &mut staged)?;
    }
    staged.commit()?;
    stdout
        .write_all(est.text().as_bytes())
        .context("출력 실패")?;
    Ok(())
}

fn index_cpp(
    options: atlas_cpp::Options<'_>,
    args: BuildArgs,
    cache: Option<&atlas_cpp::cache::Cache>,
    shard: Option<(usize, usize)>,
    progress: Option<&ProgressSink>,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let out = args.output().to_owned();
    let append = args.append;
    let use_bin_cache = !args.no_bin_cache;
    let bin_cache = args.bin_cache;
    let range = history_range(args.commits, args.last, &append, &args.to, use_bin_cache)?;
    let report = args.report.as_deref();
    let statechart = args.statechart.as_deref();
    let mut staged = StagedSet::default();
    let diagnostics = (args.diagnostics_out.as_deref())
        .map(|dest| staged.reserve(dest))
        .transpose()?;
    let cost_profile_out = (args.cost_profile_out.as_deref())
        .map(|dest| staged.reserve(dest))
        .transpose()?;
    let shard_gather_out = (args.shard_gather_out.as_deref())
        .map(|dest| staged.reserve(dest))
        .transpose()?;
    let (built, summary) = match range {
        None => {
            let shard_by = match args.shard_by.as_deref() {
                None | Some("mod") => atlas_cpp::ShardBy::Mod,
                Some("group") => atlas_cpp::ShardBy::Group,
                Some("cost") => atlas_cpp::ShardBy::Cost,
                Some("block") => atlas_cpp::ShardBy::Block,
                Some(other) => {
                    return Err(Failure::Other(anyhow::anyhow!(
                        "알 수 없는 --shard-by 값: {other} (mod, group, cost, block 중 하나)"
                    )));
                }
            };
            let extra = atlas_cpp::Extra {
                collect_coverage: report.is_some(),
                diagnostics_out: diagnostics.as_deref(),
                shard_by,
                pch_warm: args.pch_warm,
                no_code: args.no_code,
                cost_profiles: args.cost_profile,
                cost_profile_out,
                shard_queue: args.shard_queue,
                reclaim_claims: args.reclaim_claims,
                shard_gather_out,
                merge_shards: args.merge_shards,
                progress,
                ..cpp_extra(args.cpp, cache, shard)
            };
            if let (Some(_), Some(cache)) = (extra.shard_queue.as_deref(), cache) {
                return build_shard(
                    &options,
                    &extra,
                    "shard-queue",
                    cache,
                    (report, staged),
                    stdout,
                );
            }
            if let (Some((k, n)), Some(cache)) = (shard, cache) {
                let what = format!("shard {k}/{n}");
                return build_shard(&options, &extra, &what, cache, (report, staged), stdout);
            }
            if let (true, Some(cache)) = (extra.pch_warm, cache) {
                let out = (report, staged);
                return build_shard(&options, &extra, "pch-warm", cache, out, stdout);
            }
            let b = cpp_snapshot(&options, &extra)?;
            let t = atlas_cpp::text(&b);
            (b, t)
        }
        Some(range) => {
            let history = atlas_cpp::history::HistoryOptions {
                options,
                range,
                cache,
            };
            let outcome = atlas_cpp::history::build_history_owned_with_progress(history, progress)?;
            match outcome {
                atlas_cpp::history::Outcome::Built(h) => {
                    let t = atlas_cpp::history::text(&h);
                    (h.built, t)
                }
                atlas_cpp::history::Outcome::UpToDate { last } => {
                    return run_build::up_to_date(
                        append,
                        args.to.as_deref(),
                        last,
                        statechart,
                        report,
                        use_bin_cache,
                        bin_cache,
                        &out,
                        stdout,
                    );
                }
            }
        }
    };
    let span = Span::start(progress, "write");
    write_cpp(
        built,
        summary,
        statechart,
        args.no_code,
        bin_cache,
        (report, staged),
        &out,
        stdout,
    )?;
    span.end();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn write_cpp(
    mut built: atlas_cpp::Built,
    summary: String,
    statechart: Option<&Path>,
    no_code: bool,
    bin_cache: bool,
    (report, mut staged): (Option<&Path>, StagedSet),
    out: &Path,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    if let Some(dir) = statechart {
        chart::attach(&mut built.atlas, dir)?;
    }
    if no_code {
        build::strip_code(&mut built.atlas);
    }
    let chart_report = chart::report(&built.atlas)?;
    let mut laps = atlas_cpp::Laps::new("cpp_build");
    // checked while it is written; the write ends first, and its failure goes before the check's.
    // Each hash was made from its code in this run, or came in `--append` data checked when read
    let (checked, written) = par::both(
        || validate_atlas_skip_body_hashes(&built.atlas),
        || staged.atlas(out, &built.atlas),
    );
    let written_source = written?;
    laps.lap("validate_write");
    if let Some(path) = report {
        write_cpp_report(path, &built.report, chart_report.as_ref(), &mut staged)?;
    }
    let shown = std::path::absolute(out).unwrap_or_else(|_| out.to_path_buf());
    let mut s = format!("{}\n{summary}", shown.display());
    if let Some(c) = &chart_report {
        s.push_str(&chart::text(c));
    }
    staged.finish(&checked, s, stdout)?;
    if bin_cache {
        publish_bin_cache(out, &mut built.atlas, &written_source);
    }
    Ok(())
}

fn write_cpp_report(
    path: &Path,
    report: &atlas_cpp::BuildReport,
    chart_report: Option<&atlas_engine::ChartReport>,
    staged: &mut StagedSet,
) -> anyhow::Result<()> {
    /// The build report with the chart's as its last field.
    #[derive(serde::Serialize)]
    struct WithChart<'a> {
        #[serde(flatten)]
        report: &'a atlas_cpp::BuildReport,
        statechart: &'a atlas_engine::ChartReport,
    }
    let compact = !report.unit_coverage.is_empty();
    match chart_report {
        Some(statechart) => write_json(path, &WithChart { report, statechart }, compact, staged),
        None => write_json(path, report, compact, staged),
    }
}

/// Stages `value` as JSON and a newline, written as it is serialized: a report lists every unit's
/// headers, so its text is never held whole, and one that does is `compact`, not indented.
fn write_json(
    path: &Path,
    value: &impl serde::Serialize,
    compact: bool,
    staged: &mut StagedSet,
) -> anyhow::Result<()> {
    staged.write(path, |w| {
        if compact {
            serde_json::to_writer(&mut *w, value)?;
        } else {
            serde_json::to_writer_pretty(&mut *w, value)?;
        }
        w.write_all(b"\n")
    })
}

/// Factory for `cpp-worker` subprocesses: single-threaded libclang inside each worker (the worker
/// runs on its own 16 MiB stack) with background priority disabled, shared by `build` and `update`.
pub(super) fn spawn_worker() -> anyhow::Result<impl Fn() -> std::process::Command + Sync> {
    let exe = std::env::current_exe().context("실행 파일 경로")?;
    Ok(move || {
        let mut c = std::process::Command::new(&exe);
        c.arg("cpp-worker")
            .env("LIBCLANG_NOTHREADS", "1")
            .env("LIBCLANG_BGPRIO_DISABLE", "1");
        c
    })
}

fn check_cpp_options(args: &BuildArgs) -> Result<(), Failure> {
    let given: Vec<_> = [
        ("--scip", args.scip.is_some()),
        ("--features", !args.features.is_empty()),
        ("--all-features", args.all_features),
        ("--no-default-features", args.no_default_features),
        ("--rust-analyzer", args.rust_analyzer.is_some()),
    ]
    .into_iter()
    .filter_map(|(n, g)| g.then_some(n))
    .collect();
    if !given.is_empty() {
        return Err(Failure::Other(anyhow::anyhow!(
            "C/C++ 빌드는 {}를 받지 않음",
            given.join(", ")
        )));
    }
    Ok(())
}

fn cpp_extra(
    cpp: crate::CppArgs,
    cache: Option<&atlas_cpp::cache::Cache>,
    shard: Option<(usize, usize)>,
) -> atlas_cpp::Extra<'_> {
    atlas_cpp::Extra {
        cache,
        no_git: cpp.no_git,
        no_cmake: cpp.no_cmake,
        snapshot_id: cpp.snapshot_id,
        snapshot_label: cpp.snapshot_label,
        symlinks_keep: cpp.symlinks.map(|s| s == "keep"),
        include_roots: cpp.include_root,
        path_map: cpp.path_map,
        overlay: cpp.overlay,
        clang_resource_dir: cpp.clang_resource_dir,
        no_ir: cpp.no_ir,
        fast_pch: cpp.fast_pch,
        shard,
        cache_errors: cpp.cache_errors,
        max_rss: cpp.max_rss,
        ..atlas_cpp::Extra::default()
    }
}

fn build_shard(
    options: &atlas_cpp::Options,
    extra: &atlas_cpp::Extra,
    what: &str,
    cache: &atlas_cpp::cache::Cache,
    (report, mut staged): (Option<&Path>, StagedSet),
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    // only the cache is filled: no data, no bridges, no validation
    let shard_report = atlas_cpp::build_with(options, extra)?.report;
    if let Some(path) = report {
        write_cpp_report(path, &shard_report, None, &mut staged)?;
    }
    staged.commit()?;
    writeln!(
        stdout,
        "[cpp] {what}: translationUnits={}, cache={}",
        shard_report.translation_units,
        cache.dir().display()
    )
    .context("출력 실패")?;
    if let Some(p) = &shard_report.pch {
        stdout
            .write_all(atlas_cpp::pch_text(p).as_bytes())
            .context("출력 실패")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{StagedSet, write_cpp_report};

    #[test]
    fn the_streamed_report_is_the_indented_value_with_the_chart_last() {
        let report = atlas_cpp::BuildReport {
            inferred_edge_ratio: 0.1234,
            edges: [("call".to_string(), 2)].into_iter().collect(),
            ..Default::default()
        };
        let chart = atlas_engine::ChartReport {
            name: "차트".into(),
            states: 1,
            transitions: 0,
            actions: 0,
            invariants: 0,
            bug_steps: None,
            unmapped: vec!["a".into()],
            unused: Vec::new(),
            unchecked: Vec::new(),
            off_path: Vec::new(),
        };
        let dir = std::env::temp_dir().join(format!("atlas-cpp-report-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (k, chart) in [None, Some(&chart)].into_iter().enumerate() {
            let mut want = serde_json::to_value(&report).unwrap();
            if let Some(c) = chart {
                want["statechart"] = serde_json::to_value(c).unwrap();
            }
            let path = dir.join(format!("{k}.json"));
            let mut staged = StagedSet::default();
            write_cpp_report(&path, &report, chart, &mut staged).unwrap();
            assert!(!path.exists(), "published by commit alone");
            staged.commit().unwrap();
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                serde_json::to_string_pretty(&want).unwrap() + "\n"
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
