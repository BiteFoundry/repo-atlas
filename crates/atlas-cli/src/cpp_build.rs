use super::{BuildArgs, build, chart, format::*, head_commit, load_config, merge, run_build};
use anyhow::Context;
use atlas_model::validate;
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
/// `update` compares.
pub(super) fn cpp_snapshot(
    options: &atlas_cpp::Options,
    extra: &atlas_cpp::Extra,
) -> anyhow::Result<atlas_cpp::Built> {
    let (dir, exclude) = (&options.dir, &options.config.exclude);
    let mut b = atlas_cpp::build_with(options, extra)?;
    let bridge_start = std::time::Instant::now();
    let tcl_test_globs = options
        .config
        .tcl
        .as_ref()
        .map(|t| t.test_globs.clone())
        .unwrap_or_default();
    let ran_bridge = !b.tcl.is_empty() || !b.py.is_empty() || merge::can_bridge_ts(&b.atlas);
    if !b.tcl.is_empty() {
        let tcl = atlas_tcl::build(&atlas_tcl::Options {
            dir: dir.clone(),
            repo: options.repo.clone(),
            commit: options.commit.clone(),
            exclude: exclude.clone(),
            test_globs: tcl_test_globs,
        })?;
        merge::merge_tcl(&mut b, &tcl);
        merge::ensure_cpp_tcl_commands(&mut b, &tcl.export);
    }
    merge::apply_cpp_surfaces(&mut b);
    if !b.py.is_empty() {
        let py = atlas_py::build(&atlas_py::Options {
            dir: dir.clone(),
            repo: options.repo.clone(),
            commit: options.commit.clone(),
            exclude: exclude.clone(),
        })?;
        merge::merge_py(&mut b, py);
    }
    merge::build_and_merge_ts(&mut b.atlas, dir, exclude)?;
    if ran_bridge {
        b.times
            .push(("브리지", bridge_start.elapsed().as_secs_f64()));
    }
    Ok(b)
}

fn history_range(
    commits: Option<String>,
    last: Option<usize>,
    append: &Option<PathBuf>,
    to: &Option<String>,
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
            let data = read_checked(path)?;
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
    rerun_with_found_libclang()?;
    let config = load_config(dir, args.config.as_deref())?;
    let name = match args.name.take() {
        Some(n) => n,
        None => std::path::absolute(dir)
            .context("폴더 경로")?
            .file_name()
            .map_or_else(|| "repo".into(), |n| n.to_string_lossy().into_owned()),
    };
    let commit = head_commit(dir);
    let jobs = args.jobs.map_or_else(
        || std::thread::available_parallelism().map_or(1, |n| n.get().min(16)),
        usize::from,
    );
    let exe = std::env::current_exe().context("실행 파일 경로")?;
    let worker = move || {
        let mut c = std::process::Command::new(&exe);
        c.arg("cpp-worker");
        c
    };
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
        config: &config,
    };
    let cache = if args.no_cache {
        None
    } else {
        atlas_cpp::libclang_available().map_err(|e| anyhow::anyhow!(e))?;
        let d = args
            .cache_dir
            .take()
            .unwrap_or_else(atlas_cpp::cache::Cache::default_dir);
        Some(atlas_cpp::cache::Cache::open(&d)?)
    };
    index_cpp(options, args, cache.as_ref(), shard, stdout)
}

fn index_cpp(
    options: atlas_cpp::Options<'_>,
    args: BuildArgs,
    cache: Option<&atlas_cpp::cache::Cache>,
    shard: Option<(usize, usize)>,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let append = args.append;
    let out = args
        .out
        .or_else(|| append.clone())
        .unwrap_or_else(|| PathBuf::from("atlas-data.json"));
    let range = history_range(args.commits, args.last, &append, &args.to)?;
    let report = args.report.as_deref();
    let statechart = args.statechart.as_deref();
    let (built, summary) = match range {
        None => {
            let extra = cpp_extra(args.cpp, cache, shard);
            if let (Some((k, n)), Some(cache)) = (shard, cache) {
                return build_shard(&options, &extra, (k, n), cache, report, stdout);
            }
            let b = cpp_snapshot(&options, &extra)?;
            let t = atlas_cpp::text(&b);
            (b, t)
        }
        Some(range) => {
            let outcome =
                atlas_cpp::history::build_history_owned(atlas_cpp::history::HistoryOptions {
                    options,
                    range,
                    cache,
                })?;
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
                        &out,
                        stdout,
                    );
                }
            }
        }
    };
    write_cpp(
        built,
        summary,
        statechart,
        args.no_code,
        report,
        &out,
        stdout,
    )
}

fn write_cpp(
    mut built: atlas_cpp::Built,
    summary: String,
    statechart: Option<&Path>,
    no_code: bool,
    report: Option<&Path>,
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
    let data = serde_json::to_value(&built.atlas).context("데이터 직렬화")?;
    // 17-2: only the value is written from here, so the data goes before its text is made
    let build_report = built.report;
    drop(built.atlas);
    let checked = validate(&data);
    write_json_file(out, &data)?;
    if let Some(path) = report {
        let mut v = serde_json::to_value(&build_report).context("보고서 직렬화")?;
        if let Some(c) = &chart_report {
            v["statechart"] = serde_json::to_value(c).context("보고서 직렬화")?;
        }
        let r = serde_json::to_string_pretty(&v).context("보고서 직렬화")?;
        std::fs::write(path, r + "\n").with_context(|| format!("{} 쓰기 실패", path.display()))?;
    }
    let shown = std::path::absolute(out).unwrap_or_else(|_| out.to_path_buf());
    let mut s = format!("{}\n{summary}", shown.display());
    if let Some(c) = &chart_report {
        s.push_str(&chart::text(c));
    }
    s.push_str(&text_report(&checked));
    stdout.write_all(s.as_bytes()).context("출력 실패")?;
    if checked.ok() {
        Ok(())
    } else {
        Err(Failure::Data)
    }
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
        cmake_build: None,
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
    }
}

fn build_shard(
    options: &atlas_cpp::Options,
    extra: &atlas_cpp::Extra,
    (k, n): (usize, usize),
    cache: &atlas_cpp::cache::Cache,
    report: Option<&Path>,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    // only the cache is filled: no data, no bridges, no validation
    let shard_report = atlas_cpp::build_with(options, extra)?.report;
    if let Some(path) = report {
        let r = serde_json::to_string_pretty(&shard_report).context("보고서 직렬화")?;
        std::fs::write(path, r + "\n").with_context(|| format!("{} 쓰기 실패", path.display()))?;
    }
    writeln!(
        stdout,
        "[cpp] shard {k}/{n}: translationUnits={}, cache={}",
        shard_report.translation_units,
        cache.dir().display()
    )
    .context("출력 실패")?;
    Ok(())
}
