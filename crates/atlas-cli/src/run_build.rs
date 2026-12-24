use super::{args::*, build, chart, cpp_build, format::*, script_build};
use crate::output_guard::{StagedSet, preflight_many, same_file};
use anyhow::Context;
use atlas_cpp::progress::{ProgressSink, Span};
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

/// Whether `dest` is a `.sg01` file right in `dir`, however either is spelled.
fn is_shard_of(dest: &Path, dir: &Path) -> bool {
    let dest = std::path::absolute(dest).unwrap_or_else(|_| dest.to_path_buf());
    dest.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("sg01"))
        && dest.parent().is_some_and(|parent| same_file(parent, dir))
}

impl BuildArgs {
    pub(super) fn output(&self) -> &Path {
        self.out
            .as_deref()
            .or(self.append.as_deref())
            .or(self.data.as_deref())
            .unwrap_or(Path::new("atlas-data.json"))
    }

    fn check_outputs(&self, out: bool, report: bool) -> anyhow::Result<()> {
        let mut inputs: Vec<_> = self
            .scip
            .iter()
            .chain(&self.compile_commands)
            .chain(&self.cost_profile)
            .cloned()
            .collect();
        for p in &self.merge_shards {
            inputs.push(p.clone());
            // it is made before the folder is listed, which would take it for a shard
            if let Some(dest) = &self.progress_jsonl
                && p.is_dir()
                && is_shard_of(dest, p)
            {
                anyhow::bail!(
                    "--progress-jsonl {}이 --merge-shards 폴더 {}의 샤드 입력으로 읽힘. 다른 폴더나 확장자를 쓸 것",
                    dest.display(),
                    p.display()
                );
            }
            if p.is_dir()
                && let Ok(entries) = std::fs::read_dir(p)
            {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("sg01"))
                    {
                        inputs.push(path);
                    }
                }
            }
        }
        if let Some(qdir) = &self.shard_queue {
            inputs.extend([
                qdir.clone(),
                qdir.join("plan.json"),
                qdir.join("plan.lock"),
                qdir.join("plan.tmp"),
                qdir.join("claims"),
            ]);
            let claims_dir = qdir.join("claims");
            if claims_dir.is_dir()
                && let Ok(entries) = std::fs::read_dir(&claims_dir)
            {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().is_some_and(|e| e == "claim") {
                        inputs.push(path);
                    }
                }
            }
            for (_, dest) in [
                ("--report", self.report.as_deref().filter(|_| report)),
                ("--diagnostics-out", self.diagnostics_out.as_deref()),
                ("--cost-profile-out", self.cost_profile_out.as_deref()),
                ("--shard-gather-out", self.shard_gather_out.as_deref()),
                ("--progress-jsonl", self.progress_jsonl.as_deref()),
            ] {
                if let Some(dest) = dest
                    && dest
                        .parent()
                        .is_some_and(|parent| same_file(parent, &claims_dir))
                {
                    anyhow::bail!(
                        "출력 {}이 --shard-queue claims 폴더 {} 안과 겹침",
                        dest.display(),
                        claims_dir.display()
                    );
                }
            }
        }
        if let Some(dir) = &self.dir {
            inputs.push(
                self.config
                    .clone()
                    .unwrap_or_else(|| dir.join("atlas.toml")),
            );
        }
        if let Some(dir) = &self.statechart {
            inputs.extend(["SPEC.tla", "graph.dot", "trace.json"].map(|name| dir.join(name)));
            inputs.extend(
                ["SPEC.cfg", "report.md"]
                    .map(|name| dir.join(name))
                    .into_iter()
                    .filter(|p| p.exists()),
            );
        }
        preflight_many(
            out.then(|| self.output()),
            &[
                ("--report", self.report.as_deref().filter(|_| report)),
                ("--diagnostics-out", self.diagnostics_out.as_deref()),
                ("--cost-profile-out", self.cost_profile_out.as_deref()),
                ("--shard-gather-out", self.shard_gather_out.as_deref()),
                ("--progress-jsonl", self.progress_jsonl.as_deref()),
            ],
            self.append.as_deref().or(self.data.as_deref()),
            &inputs,
            self.overwrite,
        )
    }
}

/// Runs `work` with the file of `--progress-jsonl`, whose last line says how it ended. Called once
/// every check of the options has passed, in the process that builds. A build that succeeded still
/// fails when its events could not be written.
pub(super) fn with_progress(
    path: Option<&Path>,
    overwrite: bool,
    lang: &str,
    work: impl FnOnce(Option<&ProgressSink>) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let sink = path
        .map(|path| ProgressSink::open(path, overwrite, lang))
        .transpose()?;
    let result = work(sink.as_ref());
    if let (Some(sink), Some(path)) = (&sink, path) {
        match &result {
            Ok(()) => {
                sink.done();
                sink.finish()
                    .with_context(|| format!("--progress-jsonl {} 쓰기 실패", path.display()))?;
            }
            Err(Failure::Data) => sink.error("데이터 검증 실패"),
            Err(Failure::Other(e)) => sink.error(&format!("{e:#}")),
        }
    }
    result
}

/// `repo-atlas build`: index the repository, validate and publish data and report.
pub(super) fn run_build(mut args: BuildArgs, stdout: &mut impl Write) -> Result<(), Failure> {
    let has_cpp_mode = args.shard.is_some()
        || args.shard_queue.is_some()
        || args.pch_warm
        || args.estimate
        || !args.merge_shards.is_empty()
        || !args.cost_profile.is_empty()
        || args.cost_profile_out.is_some()
        || args.shard_gather_out.is_some();
    if let Some(data) = &args.data {
        if has_cpp_mode {
            return Err(Failure::Other(anyhow::anyhow!(
                "--data는 --shard, --shard-queue, --pch-warm, --estimate, --merge-shards, --cost-profile, --cost-profile-out, --shard-gather-out과 함께 쓸 수 없음"
            )));
        }
        args.check_outputs(true, true)?;
        let sc = args.statechart.as_deref().context("--statechart")?;
        return chart_onto(
            data,
            sc,
            args.out.as_deref(),
            args.report.as_deref(),
            !args.no_bin_cache,
            args.bin_cache,
            stdout,
        );
    }
    let dir = args.dir.as_deref().context("cargo workspace 폴더")?;
    let lang = args
        .lang
        .unwrap_or_else(|| detect_lang(dir, args.compile_commands.is_some()));
    let history = args.commits.is_some() || args.last.is_some() || args.append.is_some();
    let shard = args.shard.as_deref().map(parse_shard).transpose()?;
    if args.diagnostics_out.is_some() && lang != Lang::Cpp {
        return Err(Failure::Other(anyhow::anyhow!(
            "--diagnostics-out은 C/C++ 빌드(--lang cpp)에만 씀"
        )));
    }
    if args.shard_gather_out.is_some() && args.shard_by.as_deref() != Some("block") {
        return Err(Failure::Other(anyhow::anyhow!(
            "--shard-gather-out은 --shard-by block과 함께만 씀"
        )));
    }
    if args.shard_queue.is_some() && args.cache_dir.is_none() {
        return Err(Failure::Other(anyhow::anyhow!(
            "--shard-queue는 공유 --cache-dir <DIR> 지정이 필요함"
        )));
    }
    // the builds that only fill the cache
    let cache_only = shard
        .map(|_| "--shard는")
        .or_else(|| args.shard_queue.as_ref().map(|_| "--shard-queue는"))
        .or(args.pch_warm.then_some("--pch-warm은"));
    let cache_cpp_mode =
        cache_only.or((!args.merge_shards.is_empty()).then_some("--merge-shards는"));
    check_snapshot_options(lang, history, cache_cpp_mode, args.no_cache, &args.cpp)?;
    if (args.estimate || !args.cost_profile.is_empty() || args.cost_profile_out.is_some())
        && (lang != Lang::Cpp || history)
    {
        return Err(Failure::Other(anyhow::anyhow!(
            "--estimate, --cost-profile, --cost-profile-out은 히스토리 없는 C/C++ 빌드(--lang cpp)에만 씀"
        )));
    }
    let writes_atlas = cache_only.is_none() && !args.estimate;
    args.check_outputs(writes_atlas, matches!(lang, Lang::Rust | Lang::Cpp))?;
    let dir = args.dir.take().unwrap();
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
            "--no-git, --no-cmake, --snapshot-id, --snapshot-label, --symlinks, --include-root, --path-map, --overlay, --clang-resource-dir, --fast-pch, --cache-errors, --max-rss는 히스토리 없는 C/C++ 빌드(--lang cpp)에만, --no-ir는 히스토리 없는 Rust나 C/C++ 빌드에만 씀"
        )));
    }
    Ok(())
}

fn build_rust(dir: PathBuf, args: BuildArgs, stdout: &mut impl Write) -> Result<(), Failure> {
    let out = args.output().to_owned();
    let BuildArgs {
        compile_commands,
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
        bin_cache,
        no_bin_cache,
        cpp,
        progress_jsonl,
        overwrite,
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
    let options = build::Options {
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
    };
    let checked = build::check(&options)?;
    with_progress(progress_jsonl.as_deref(), overwrite, "rust", |progress| {
        let extract = Span::start(progress, "extract");
        let outcome = build::run(&options, checked)?;
        extract.end();
        let write = Span::start(progress, "write");
        match outcome {
            build::Outcome::Built(built) => {
                write_rust(built, statechart, no_code, bin_cache, out, report, stdout)?;
            }
            build::Outcome::UpToDate { last } => up_to_date(
                append,
                to.as_deref(),
                last,
                statechart.as_deref(),
                report.as_deref(),
                !no_bin_cache,
                bin_cache,
                &out,
                stdout,
            )?,
        }
        write.end();
        Ok(())
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn up_to_date(
    append: Option<PathBuf>,
    to: Option<&str>,
    last: String,
    statechart: Option<&Path>,
    report: Option<&Path>,
    use_bin_cache: bool,
    bin_cache: bool,
    out: &Path,
    stdout: &mut impl Write,
) -> Result<(), Failure> {
    let from = append.context("--append")?;
    if let Some(sc) = statechart {
        return chart_onto(
            &from,
            sc,
            Some(out),
            report,
            use_bin_cache,
            bin_cache,
            stdout,
        );
    }
    let mut s = format!(
        "{}: 새 커밋 없음. 마지막 커밋 {last}이 {}와 같아 데이터를 그대로 둠\n",
        from.display(),
        to.unwrap_or("HEAD")
    );
    if !same_file(&from, out) {
        // Stage a streaming copy first and validate that exact temp file so memory and disk bytes
        // cannot diverge even if `from` is replaced concurrently.
        let mut staged = StagedSet::default();
        let tmp = staged.reserve(out)?;
        let written_source = {
            let mut src = std::fs::File::open(&from)
                .with_context(|| format!("{} 읽기 실패", from.display()))?;
            let dst = std::fs::File::create(&tmp)
                .with_context(|| format!("{} 쓰기 실패", out.display()))?;
            let mut hw = atlas_model::binary::HashingWriter::new(
                std::io::BufWriter::with_capacity(256 * 1024, dst),
            );
            std::io::copy(&mut src, &mut hw)
                .and_then(|_| hw.flush())
                .with_context(|| format!("{} 쓰기 실패", out.display()))?;
            hw.into_source(env!("CARGO_PKG_VERSION")).1
        };
        let mut atlas = read_checked_with_cache(&tmp, false)?;
        staged.commit()?;
        if bin_cache {
            publish_bin_cache(out, &mut atlas, &written_source);
        }
        s.push_str(&format!("{}에 그대로 복사함\n", out.display()));
    } else if bin_cache {
        // `load_validated_result(..., true)` hashes, validates, re-verifies on the same open file
        // handle, and publishes the `.abin` cache without TOCTOU.
        read_checked_with_cache(&from, true)?;
    }
    stdout.write_all(s.as_bytes()).context("출력 실패")?;
    Ok(())
}

fn write_rust(
    mut built: Box<build::Built>,
    statechart: Option<PathBuf>,
    no_code: bool,
    bin_cache: bool,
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
    let mut staged = StagedSet::default();
    let (checked, written) = atlas_common::par::both(
        || validate_atlas(&built.atlas),
        || staged.atlas(&out, &built.atlas),
    );
    let written_source = written?;
    if let Some(path) = report {
        write_rust_report(&built, chart_report.as_ref(), &path, &mut staged)?;
    }
    let shown = std::path::absolute(&out).unwrap_or_else(|_| out.clone());
    let mut s = format!("{}\n{}", shown.display(), build::text(&built));
    if let Some(c) = &chart_report {
        s.push_str(&chart::text(c));
    }
    staged.finish(&checked, s, stdout)?;
    if bin_cache {
        publish_bin_cache(&out, &mut built.atlas, &written_source);
    }
    Ok(())
}

fn write_rust_report(
    built: &build::Built,
    chart_report: Option<&atlas_engine::ChartReport>,
    path: &Path,
    staged: &mut StagedSet,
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
    staged.bytes(path, (r + "\n").as_bytes())
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    #[test]
    fn progress_overlaps_no_input_or_output() {
        let dir = std::env::temp_dir().join(format!("atlas-progress-cli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("queue/claims")).unwrap();
        let check = |progress: &str, options: &[&str]| {
            let path = |n: &str| dir.join(n).to_str().unwrap().to_owned();
            let mut cli = vec!["repo-atlas".to_owned(), "build".into(), path("")];
            cli.extend(["--overwrite".into(), "--out".into(), path("out.json")]);
            cli.extend(["--progress-jsonl".into(), path(progress)]);
            for pair in options.chunks(2) {
                let raw = pair[0] == "--shard";
                let value = if raw { pair[1].into() } else { path(pair[1]) };
                cli.extend([pair[0].into(), value]);
            }
            let crate::Command::Build(args) = crate::Cli::try_parse_from(cli).unwrap().command
            else {
                panic!("build");
            };
            args.check_outputs(true, true)
        };
        check("p.jsonl", &["--shard-queue", "queue"]).unwrap();
        for (progress, options) in [
            ("out.json", &[][..]),
            ("atlas.toml", &[]),
            ("x", &["--config", "x"]),
            ("x", &["--report", "x"]),
            ("x", &["--diagnostics-out", "x"]),
            ("x", &["--cost-profile", "x"]),
            ("x", &["--cost-profile-out", "x"]),
            ("x", &["--shard-gather-out", "x", "--shard", "0/2"]),
            ("x", &["--compile-commands", "x"]),
            ("x", &["--append", "x"]),
            ("x", &["--scip", "x"]),
            ("x", &["--merge-shards", "x"]),
            ("queue/plan.json", &["--shard-queue", "queue"]),
            ("queue/claims/p.jsonl", &["--shard-queue", "queue"]),
        ] {
            assert!(check(progress, options).is_err(), "{progress} {options:?}");
            assert!(!dir.join(progress).exists());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
