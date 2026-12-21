use super::*;

use super::{
    features::check_features,
    probe::probe_build_env,
    scip::{IndexedScip, index_cached, is_standard_ra_cmd},
};

fn repo_name(o: &Options) -> anyhow::Result<String> {
    Ok(match &o.name {
        Some(n) => n.clone(),
        None => std::path::absolute(&o.dir)?
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "repo".into()),
    })
}

// Cargo resolves hierarchical config, includes, and target-specific tables for us.
fn cargo_settings(dir: &Path, ra: &str) -> Option<serde_json::Value> {
    let (cargo, prefix) = crate::mir::cargo_for_ra(ra)?;
    let output = std::process::Command::new(cargo)
        .args(prefix)
        .args(["-Zunstable-options", "config", "get", "--format=json"])
        .env("RUSTC_BOOTSTRAP", "1")
        .current_dir(dir)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| serde_json::from_slice(&output.stdout).ok())
        .flatten()
}

pub(super) fn compatible_flags(settings: &serde_json::Value) -> bool {
    let conflicts = |flags: &str| {
        let words = flags.split(|c: char| c.is_whitespace() || c == '\x1f');
        if words.clone().any(|word| word.starts_with('@')) {
            return true;
        }
        let flags = words
            .collect::<String>()
            .replace("--codegen=", "-C")
            .replace("--codegen", "-C")
            .replace('_', "-");
        [
            "-Zmir",
            "-Zdump-mir",
            "-Zunpretty",
            "-Ztrim-diagnostic-paths",
            "-Copt-level",
            "--emit",
        ]
        .iter()
        .any(|option| flags.contains(option))
    };
    let custom = |flags: &serde_json::Value| match flags {
        serde_json::Value::String(s) => conflicts(s),
        serde_json::Value::Array(a) => conflicts(
            &a.iter()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(" "),
        ),
        _ => false,
    };
    !custom(&settings["build"]["rustflags"])
        && !settings["target"]
            .as_object()
            .is_some_and(|targets| targets.values().any(|v| custom(&v["rustflags"])))
        && !std::env::vars_os().any(|(k, v)| {
            k.to_str().is_some_and(|k| {
                k == "RUSTFLAGS"
                    || k == "CARGO_ENCODED_RUSTFLAGS"
                    || k == "CARGO_BUILD_RUSTFLAGS"
                    || k.starts_with("CARGO_TARGET_") && k.ends_with("_RUSTFLAGS")
            }) && conflicts(&v.to_string_lossy())
        })
}

pub(super) fn single_job_requested() -> bool {
    use clap::Parser;
    matches!(crate::Cli::try_parse(), Ok(crate::Cli { command: crate::Command::Build(args) }) if args.jobs == Some(1))
}

pub(super) fn overlap_budget(jobs: Option<i64>, cpus: usize) -> bool {
    cpus > 1
        && match jobs {
            Some(n) if n < 0 => (cpus as i64).saturating_add(n) > 1,
            Some(n) => n > 1,
            None => true,
        }
}

fn same_compiler(probe: &BuildEnv, actual: &BuildEnv) -> bool {
    probe.rust_analyzer_command == actual.rust_analyzer_command
        && probe.rust_analyzer_version == actual.rust_analyzer_version
        && probe.target_cfg == actual.target_cfg
        && probe.target_triple == actual.target_triple
        && probe.target_multi == actual.target_multi
        && probe.index_source == actual.index_source
}

/// Whether the speculative probe, which asked about `ra` and `ver` with no cache hit, asked what
/// the probe of `indexed` would: an index without a version has the probe ask that rust-analyzer.
fn probed((ra, ver): &(String, String), indexed: &IndexedScip) -> bool {
    *ra == indexed.ra
        && indexed.version.as_deref().is_none_or(|v| v == ver.trim())
        && !indexed.cache_hit
}

pub(super) fn finish_compiler<T>(
    speculative: Option<(BuildEnv, T)>,
    actual: &BuildEnv,
    collect: impl FnOnce() -> T,
) -> T {
    speculative
        .filter(|(probe, _)| same_compiler(probe, actual))
        .map(|(_, output)| output)
        .unwrap_or_else(collect)
}

pub(super) struct Snapshot<'a> {
    pub(super) dir: &'a Path,
    pub(super) o: &'a Options,
    pub(super) ra_override: Option<&'a str>,
    pub(super) config: &'a Config,
    pub(super) target_dir: Option<&'a Path>,
    pub(super) allow_overlap: bool,
}

impl Snapshot<'_> {
    /// One snapshot of the checkout at `dir`.
    pub(super) fn extract(
        &self,
        scip: Option<Vec<u8>>,
        commit: BaseCommit,
        times: &mut Vec<(&'static str, f64)>,
    ) -> anyhow::Result<(Atlas, BuildReport, Option<String>)> {
        let Self {
            dir,
            o,
            config,
            target_dir,
            ..
        } = *self;
        let t = Instant::now();
        let features = Features::of(config);
        let load = || -> anyhow::Result<_> {
            let (workspace, metadata) = Workspace::load_with_metadata(dir)
                .with_context(|| format!("{} 의 cargo workspace", dir.display()))?;
            check_features(&metadata, &features)?;
            Ok((workspace, metadata))
        };
        // An external index is independent of Cargo's JSON. Decode it while Cargo
        // runs, still reporting workspace and feature errors before SCIP errors.
        let decode = |bytes: Vec<u8>| (Instant::now(), Index::from_bytes(&bytes));
        let ((workspace, metadata), external) = if self.allow_overlap && scip.is_some() {
            let (loaded, decoded) = atlas_common::par::both(load, || scip.map(decode));
            (loaded?, decoded)
        } else {
            (load()?, scip.map(decode))
        };
        let compiler = crate::mir::Compiler {
            dir,
            workspace: &workspace,
            config,
            features: &features,
            target_dir,
        };
        let ((t, index), build_env, collected) = if let Some(index) = external {
            let env = probe_build_env(dir, o, config, None);
            let collected = compiler.collect(&env, None, false, o.no_ir, &metadata);
            (index, env, collected)
        } else {
            let (bytes, env, collected) = self.index(&compiler, &metadata, t, times)?;
            (decode(bytes), env, collected)
        };
        let index = index?;
        let used_ra = build_env.rust_analyzer_command.clone();
        let (mir_units, mir_report) = collected.mir;
        let mono_ir = collected.ir;
        times.extend(collected.times);

        let source = atlas_common::source_input::SourceReader::new(dir);
        let read = |rel: &str| source.read(rel);
        let input = Input {
            index: &index,
            workspace: &workspace,
            read: &read,
            repo: Repo {
                name: repo_name(o)?,
                badge: None,
                example: None,
                version: None,
                lang: None,
                library: (o.library || config.repo.library).then_some(true),
            },
            commit,
            config,
        };
        let (mut atlas, mut report) = atlas_extract::try_extract_with_compiler(
            &input,
            &build_env,
            &mir_units,
            mono_ir.as_ref(),
        )?;
        crate::merge::build_and_merge_ts(&mut atlas, dir, &config.exclude)?;
        report.implicit_drop_mir = Some(mir_report);
        report.source_input = Some(source.finish());
        times.push(("추출", t.elapsed().as_secs_f64()));
        eprintln!(
            "{}",
            report
                .timings
                .iter()
                .map(|p| format!("{} {:.1}ms", p.phase, p.wall_ms))
                .collect::<Vec<_>>()
                .join(", ")
        );
        Ok((atlas, report, used_ra))
    }

    fn index(
        &self,
        compiler: &crate::mir::Compiler<'_>,
        metadata: &serde_json::Value,
        t: Instant,
        times: &mut Vec<(&'static str, f64)>,
    ) -> anyhow::Result<(Vec<u8>, BuildEnv, crate::mir::Collected)> {
        let Self {
            dir,
            o,
            config,
            target_dir,
            ra_override,
            allow_overlap,
        } = *self;
        let explicit_ra = ra_override.or(o.rust_analyzer.as_deref());
        let members: Vec<_> = compiler
            .workspace
            .packages
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        let resolved = explicit_ra
            .is_none_or(is_standard_ra_cmd)
            .then(|| resolve_ra(dir, explicit_ra))
            .flatten()
            .filter(|(ra, ver)| is_standard_ra_cmd(ra) && ver.starts_with("rust-analyzer "));
        let settings = resolved
            .as_ref()
            .and_then(|(ra, _)| cargo_settings(dir, ra));
        let default_flags = settings.as_ref().is_some_and(compatible_flags);
        let jobs = std::env::var("CARGO_BUILD_JOBS")
            .ok()
            .and_then(|v| v.parse().ok())
            .or_else(|| settings.as_ref()?.pointer("/build/jobs")?.as_i64());
        let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
        let candidate = resolved
            .as_ref()
            .filter(|_| allow_overlap && settings.is_some() && overlap_budget(jobs, cpus));
        std::thread::scope(|scope| -> anyhow::Result<_> {
            let worker = candidate.map(|(ra, ver)| {
                scope.spawn(|| {
                    let probe = probe_build_env(
                        dir,
                        o,
                        config,
                        Some(&IndexedScip {
                            bytes: vec![],
                            ra: ra.clone(),
                            version: Some(ver.trim().into()),
                            cache_hit: false,
                        }),
                    );
                    let output =
                        compiler.collect(&probe, Some(ra), default_flags, o.no_ir, metadata);
                    (probe, output)
                })
            });
            let indexed = index_cached(
                dir,
                explicit_ra,
                target_dir,
                compiler.features,
                &members,
                resolved.as_ref(),
                o.cache_dir.as_deref(),
            )?;
            times.push(("색인", t.elapsed().as_secs_f64()));
            let speculative = worker.map(|w| w.join().expect("compiler collector"));
            let env = speculative
                .as_ref()
                .filter(|_| candidate.is_some_and(|c| probed(c, &indexed)))
                .map_or_else(
                    || probe_build_env(dir, o, config, Some(&indexed)),
                    |(probe, _)| probe.clone(),
                );
            let collected = finish_compiler(speculative, &env, || {
                let flags =
                    default_flags && resolved.as_ref().is_some_and(|(ra, _)| ra == &indexed.ra);
                compiler.collect(&env, Some(&indexed.ra), flags, o.no_ir, metadata)
            });
            Ok((indexed.bytes, env, collected))
        })
    }
}
