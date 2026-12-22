use super::{args::*, build, chart, cpp_build, format::*, script_build};
use anyhow::Context;
use atlas_model::validate::validate_atlas;
use std::io::Write;
use std::path::{Path, PathBuf};

pub(super) fn load_config(
    dir: &Path,
    config_path: Option<&Path>,
) -> anyhow::Result<atlas_common::config::Config> {
    let path = match config_path {
        Some(p) => p.to_path_buf(),
        None => dir.join("atlas.toml"),
    };
    if path.exists() {
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("{} 읽기 실패", path.display()))?;
        atlas_common::config::Config::from_toml(&text).context("설정")
    } else {
        Ok(atlas_common::config::Config::default())
    }
}

/// The HEAD commit of `dir`, or a stand-in for an uncommitted work tree.
pub(crate) fn head_commit(dir: &Path) -> atlas_model::schema::BaseCommit {
    head_commit_if(dir, false)
}

pub(super) fn head_commit_if(dir: &Path, no_git: bool) -> atlas_model::schema::BaseCommit {
    if !no_git && let Ok(commit) = atlas_common::git::commit(dir, "HEAD") {
        return commit;
    }
    atlas_model::schema::BaseCommit {
        sha: "worktree".into(),
        title: Some("커밋되지 않은 작업 트리".into()),
        pr: None,
        merged_at: None,
    }
}

/// `repo-atlas build`: index the repository, write the data and the report, check the data.
pub(super) fn run_build(mut args: BuildArgs, stdout: &mut impl Write) -> Result<(), Failure> {
    if let Some(data) = args.data {
        let sc = args.statechart.context("--statechart")?;
        return chart_onto(
            &data,
            &sc,
            args.out.as_deref(),
            args.report.as_deref(),
            stdout,
        );
    }
    let dir = args.dir.take().context("cargo workspace 폴더")?;
    let lang = args
        .lang
        .unwrap_or_else(|| detect_lang(&dir, args.compile_commands.is_some()));
    let history = args.commits.is_some() || args.last.is_some() || args.append.is_some();
    let shard = args.shard.as_deref().map(parse_shard).transpose()?;
    // the builds that only fill the cache
    let cache_only = (shard.map(|_| "--shard는")).or(args.pch_warm.then_some("--pch-warm은"));
    check_snapshot_options(lang, history, cache_only, args.no_cache, &args.cpp)?;
    match lang {
        Lang::Cpp => cpp_build::build_cpp(&dir, args, shard, stdout),
        Lang::Rust => build_rust(dir, args, stdout),
        Lang::Python | Lang::Ts | Lang::Go | Lang::Tcl => {
            if history {
                return Err(Failure::Other(anyhow::anyhow!(
                    "--last, --commits, --append는 Rust와 C/C++ 빌드에서만 지원함"
                )));
            }
            script_build::build_script_lang(lang, &dir, args, stdout)
        }
    }
}

fn check_snapshot_options(
    lang: Lang,
    history: bool,
    cache_only: Option<&str>,
    no_cache: bool,
    cpp: &CppArgs,
) -> Result<(), Failure> {
    if let Some(flag) = cache_only
        && (lang != Lang::Cpp || history || no_cache)
    {
        return Err(Failure::Other(anyhow::anyhow!(
            "{flag} 캐시를 쓰는 히스토리 없는 C/C++ 빌드(--lang cpp)에만 씀: --no-cache, --append, --commits, --last와 함께 쓸 수 없음"
        )));
    }
    // --no-ir is Rust's too; the rest are one C/C++ snapshot's
    let no_ir = cpp.no_ir;
    let cpp_only = cpp
        != &CppArgs {
            no_ir,
            ..CppArgs::default()
        };
    if (history && (cpp_only || no_ir))
        || (lang != Lang::Cpp && (cpp_only || (no_ir && lang != Lang::Rust)))
    {
        return Err(Failure::Other(anyhow::anyhow!(
            "--no-git, --no-cmake, --snapshot-id, --snapshot-label, --symlinks, --include-root, --path-map, --overlay, --clang-resource-dir, --fast-pch는 히스토리 없는 C/C++ 빌드(--lang cpp)에만, --no-ir는 히스토리 없는 Rust나 C/C++ 빌드에만 씀"
        )));
    }
    Ok(())
}

fn build_rust(dir: PathBuf, args: BuildArgs, stdout: &mut impl Write) -> Result<(), Failure> {
    let BuildArgs {
        compile_commands,
        out,
        scip,
        name,
        report,
        rust_analyzer,
        config,
        commits,
        last,
        append,
        to,
        statechart,
        jobs,
        features,
        all_features,
        no_default_features,
        cache_dir,
        no_cache,
        no_code,
        cpp,
        ..
    } = args;
    let no_ir = cpp.no_ir;
    if compile_commands.is_some() {
        return Err(Failure::Other(anyhow::anyhow!(
            "--compile-commands는 C/C++ 빌드(--lang cpp)에만 씀"
        )));
    }
    if no_cache {
        return Err(Failure::Other(anyhow::anyhow!(
            "--no-cache는 C/C++ 빌드(--lang cpp)에만 씀"
        )));
    }
    let out = out
        .or_else(|| append.clone())
        .unwrap_or_else(|| PathBuf::from("atlas-data.json"));
    let outcome = build::run(&build::Options {
        dir,
        scip,
        name,
        library: args.library,
        rust_analyzer,
        config,
        commits,
        last,
        append: append.clone(),
        to: to.clone(),
        jobs: usize::from(jobs.unwrap_or(1)),
        features: (!features.is_empty() || all_features || no_default_features)
            .then(|| build::Features::new(&features, all_features, no_default_features)),
        no_ir,
        cache_dir,
    })?;
    let built = match outcome {
        build::Outcome::Built(b) => b,
        build::Outcome::UpToDate { last } => {
            return up_to_date(
                append,
                to.as_deref(),
                last,
                statechart.as_deref(),
                report.as_deref(),
                &out,
                stdout,
            );
        }
    };
    write_rust(built, statechart, no_code, out, report, stdout)
}

pub(super) fn up_to_date(
    append: Option<PathBuf>,
    to: Option<&str>,
    last: String,
    statechart: Option<&Path>,
    report: Option<&Path>,
    out: &Path,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let from = append.context("--append")?;
    if let Some(sc) = statechart {
        return chart_onto(&from, sc, Some(out), report, stdout);
    }
    let mut s = format!(
        "{}: 새 커밋 없음. 마지막 커밋 {last}이 {}와 같아 데이터를 그대로 둠\n",
        from.display(),
        to.unwrap_or("HEAD")
    );
    if std::path::absolute(out).context("출력 경로")?
        != std::path::absolute(&from).context("기존 데이터 경로")?
    {
        std::fs::copy(&from, out).with_context(|| format!("{} 쓰기 실패", out.display()))?;
        s.push_str(&format!("{}에 그대로 복사함\n", out.display()));
    }
    stdout.write_all(s.as_bytes()).context("출력 실패")?;
    Ok(())
}

fn write_rust(
    mut built: Box<build::Built>,
    statechart: Option<PathBuf>,
    no_code: bool,
    out: PathBuf,
    report: Option<PathBuf>,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    if let Some(dir) = &statechart {
        chart::attach(&mut built.atlas, dir)?;
    }
    if no_code {
        build::strip_code(&mut built.atlas);
    }
    let chart_report = chart::report(&built.atlas)?;
    let (checked, written) = atlas_common::par::both(
        || validate_atlas(&built.atlas),
        || write_json_file(&out, &built.atlas),
    );
    written?;
    if let Some(path) = report {
        write_rust_report(&built, chart_report.as_ref(), &path)?;
    }
    let shown = std::path::absolute(&out).unwrap_or(out);
    let mut s = format!("{}\n{}", shown.display(), build::text(&built));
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

fn write_rust_report(
    built: &build::Built,
    chart_report: Option<&atlas_engine::ChartReport>,
    path: &Path,
) -> anyhow::Result<()> {
    let r = match (chart_report, &built.atlas.index, &built.rust_analyzer) {
        (None, None, None) => serde_json::to_string_pretty(&built.report),
        (chart, index, ra) => {
            let mut v = serde_json::to_value(&built.report).context("보고서 직렬화")?;
            if let Some(r) = ra {
                v["rustAnalyzer"] = serde_json::to_value(r).context("보고서 직렬화")?;
            }
            if let Some(i) = index {
                v["index"] = serde_json::to_value(i).context("보고서 직렬화")?;
            }
            if let Some(c) = chart {
                v["statechart"] = serde_json::to_value(c).context("보고서 직렬화")?;
            }
            serde_json::to_string_pretty(&v)
        }
    }
    .context("보고서 직렬화")?;
    std::fs::write(path, r + "\n").with_context(|| format!("{} 쓰기 실패", path.display()))
}
