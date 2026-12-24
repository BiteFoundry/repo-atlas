use crate::assembly::AssemblyInput;
use crate::cost::{self, CostProfile, EstimateReport};
use crate::gather::{self, Gather, count_failures_fields};
use crate::parse::{Scope, Unit};
use crate::progress::ProgressSink;
use crate::records::hex16;
use crate::report::{CoverageScope, Diagnostics, current_peak_rss_bytes, phase};
use crate::targets::unit_owners_of;
use crate::worker::{Out, ReplyHead};
use crate::{
    BuildReport, Built, Extra, LibclangInfo, Options, PchStats, PhaseTiming, ShardBy, Targets,
    UnitCostRecord, assemble, cache, compdb, parse, paths, pch, probe_libclang_then, queue,
    shard_gather, tests_api, vfs,
};
use anyhow::{Context, bail};
use atlas_common::source_input::SourceReader;
use atlas_model::schema::{Atlas, Base, SnapshotMeta};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use atlas_common::config::{Config, CppConfig};

/// The repository's units to parse, sorted by path, and the number left out.
fn select_units(
    all: Vec<Unit>,
    scope: &Scope,
    build: Option<&Path>,
    mut skipped_files: Option<&mut Vec<String>>,
) -> (Vec<(String, Unit)>, usize) {
    let total = all.len();
    let build = build.map(|b| scope.normalize(b));
    let supported =
        |u: &Unit| {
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
        };
    let mut out: Vec<_> = all
        .into_iter()
        .filter_map(|u| {
            if build.as_ref().is_none_or(|b| !paths::within(&u.file, b))
                && supported(&u)
                && let Some(r) = scope.relative(&u.file)
            {
                return Some((r, u));
            }
            if let Some(files) = skipped_files.as_mut() {
                files.push(
                    paths::relative_to(&scope.root, &u.file)
                        .unwrap_or_else(|| paths::normalize(&u.file.to_string_lossy())),
                );
            }
            None
        })
        .collect();
    out.sort_by(|a, b| {
        (&a.0, &a.1.args, &a.1.outputs, &a.1.dir).cmp(&(&b.0, &b.1.args, &b.1.outputs, &b.1.dir))
    });
    let skipped = total - out.len();
    (out, skipped)
}

pub(super) struct Inputs {
    scope: Scope,
    overlay_vfs: vfs::OverlayVfs,
    cc: PathBuf,
    cmake_build: Option<PathBuf>,
    api_dir: Option<PathBuf>,
    units: Vec<(String, Unit)>,
    skipped: usize,
    skipped_unit_files: Vec<String>,
    collect_coverage: bool,
    no_cmake: bool,
    cache_errors: bool,
    /// `--max-rss` in bytes, where it works (Linux)
    max_rss: Option<u64>,
    cpp: CppConfig,
    libclang: LibclangInfo,
    /// what `--cost-profile` told of the units
    costs: CostProfile,
    cost_profile_out: Option<PathBuf>,
}

fn configure(
    dir: &Path,
    config: &Config,
    extra: &Extra,
) -> anyhow::Result<(Scope, vfs::OverlayVfs, vfs::PathMap, CppConfig)> {
    if let Some((k, n)) = extra.shard {
        if k >= n {
            bail!("잘못된 --shard {k}/{n}: 0 <= K < N, N >= 1이어야 함");
        }
        if extra.cache.is_none() {
            bail!("--shard는 파싱 캐시(--cache-dir)가 필요함 (--no-cache와 함께 쓸 수 없음)");
        }
    }
    if extra.pch_warm && extra.cache.is_none() {
        bail!("--pch-warm은 파싱 캐시(--cache-dir)가 필요함 (--no-cache와 함께 쓸 수 없음)");
    }
    if extra.shard_queue.is_some() && extra.cache.is_none() {
        bail!("--shard-queue는 파싱 캐시(--cache-dir)가 필요함 (--no-cache와 함께 쓸 수 없음)");
    }
    if extra.reclaim_claims && extra.shard_queue.is_none() {
        bail!("--reclaim-claims는 --shard-queue와 함께만 씀");
    }
    if extra.shard_gather_out.is_some()
        && (extra.shard.is_none() || extra.shard_by != ShardBy::Block)
    {
        bail!("--shard-gather-out은 --shard K/N --shard-by block과 함께만 씀");
    }
    if !extra.merge_shards.is_empty() {
        if extra.cache.is_none() {
            bail!(
                "--merge-shards는 파싱 캐시(--cache-dir)가 필요함 (--no-cache와 함께 쓸 수 없음)"
            );
        }
        if extra.shard.is_some() || extra.shard_queue.is_some() || extra.pch_warm {
            bail!("--merge-shards는 --shard, --shard-queue, --pch-warm과 함께 쓸 수 없음");
        }
    }
    if usize::from(extra.shard.is_some())
        + usize::from(extra.shard_queue.is_some())
        + usize::from(extra.pch_warm)
        > 1
    {
        bail!("--shard, --shard-queue, --pch-warm은 함께 쓸 수 없음");
    }
    let cpp = config.cpp.clone().unwrap_or_default();
    let symlinks_keep = extra
        .symlinks_keep
        .unwrap_or_else(|| cpp.symlinks.as_deref() == Some("keep"));
    if !dir.is_dir() {
        bail!("{} 폴더가 없음", dir.display());
    }
    let root = paths::normalize_path(dir, symlinks_keep);
    let mut exclude = config.exclude.clone();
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
    let scope = Scope {
        root,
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
        force_cpp: cpp.force_cpp,
        no_ir: extra.no_ir,
        fast_pch: extra.fast_pch || cpp.fast_pch,
        summary_labels: cpp.summary_labels.clone(),
        command_registrars: cpp.command_registrars.clone(),
        app_vars: cpp.app_vars.clone(),
        messages: cpp.messages.clone(),
    };
    Ok((scope, overlay_vfs, path_map, cpp))
}

/// An error in the options and the configuration of a build that is told without looking at the
/// compile commands: for a caller that writes something before it builds.
pub fn check_options(o: &Options, extra: &Extra) -> anyhow::Result<()> {
    configure(&o.dir, o.config, extra)?;
    CostProfile::read(&extra.cost_profiles)?;
    Ok(())
}

/// The units of the compile commands `cc` a build parses, and the number left out
/// ([`select_units`]): an error when there is none.
fn read_units(
    cc: &Path,
    scope: &Scope,
    path_map: &vfs::PathMap,
    build: Option<&Path>,
    skipped_files: Option<&mut Vec<String>>,
) -> anyhow::Result<(Vec<(String, Unit)>, usize)> {
    let units = compdb::read_with_options(cc, path_map, scope.symlinks_keep)?;
    let (units, skipped) = select_units(units, scope, build, skipped_files);
    if units.is_empty() {
        bail!(
            "{}에 이 저장소({})의 파일을 컴파일하는 명령이 없음",
            cc.display(),
            scope.root.display()
        );
    }
    Ok((units, skipped))
}

/// The units a build of `dir` with these compile commands and options parses, as
/// `compileConfig.units` lists them: a file once per configuration, sorted. `symlinks_keep` wins
/// over `config`'s `[cpp] symlinks`; the include roots and path maps are added to `config`'s.
pub fn selected_compile_units(
    dir: &Path,
    compile_commands: &Path,
    symlinks_keep: bool,
    include_roots: &[String],
    path_map: &[String],
    config: &Config,
) -> anyhow::Result<Vec<String>> {
    let extra = Extra {
        symlinks_keep: Some(symlinks_keep),
        include_roots: include_roots.to_vec(),
        path_map: path_map.to_vec(),
        ..Extra::default()
    };
    let (scope, _, path_map, _) = configure(dir, config, &extra)?;
    let cc = compdb::find(&scope.root, Some(compile_commands))?.expect("given");
    let (units, _) = read_units(&cc, &scope, &path_map, None, None)?;
    Ok(units.into_iter().map(|(rel, _)| rel).collect())
}

/// Read-only inputs resolved from an explicit CDB and any pre-existing File API reply (never runs
/// `cmake_configure`), matching a build's cache key scope and `skip_ir` vector.
#[allow(dead_code)]
pub(crate) struct InspectInputs {
    pub units: Vec<(String, Unit)>,
    pub scope: Scope,
    pub skip_ir: Vec<bool>,
    pub api_dir: Option<PathBuf>,
}

/// Resolves compile units, `Scope` (including libclang `clang_resource_dir` and `public` paths),
/// and `skip_ir` strictly read-only without running CMake configure.
#[allow(dead_code)]
pub(crate) fn select_existing_for_inspect(
    dir: &Path,
    compile_commands: &Path,
    config: &Config,
    extra: &Extra,
    repo_name: &str,
) -> anyhow::Result<InspectInputs> {
    let readonly_extra = Extra {
        no_cmake: true,
        symlinks_keep: extra.symlinks_keep,
        include_roots: extra.include_roots.clone(),
        path_map: extra.path_map.clone(),
        clang_resource_dir: extra.clang_resource_dir.clone(),
        no_ir: extra.no_ir,
        fast_pch: extra.fast_pch,
        cache_errors: extra.cache_errors,
        ..Extra::default()
    };
    let (mut scope, _overlay_vfs, path_map, _cpp) = configure(dir, config, &readonly_extra)?;
    let cc = compdb::find(&scope.root, Some(compile_commands))?.ok_or_else(|| {
        anyhow::anyhow!(
            "compile_commands.json을 찾을 수 없음: {}",
            compile_commands.display()
        )
    })?;
    let (units, _) = read_units(&cc, &scope, &path_map, None, None)?;
    let _ = probe(&mut scope, &units)?;
    let api_dir = cc.parent().map(Path::to_path_buf);
    let api = api_dir
        .as_deref()
        .map(compdb::SharedFileApi::read)
        .transpose()
        .map(Option::flatten);
    let api_ref = api.as_ref().ok().and_then(Option::as_ref);
    let folders = || {
        Targets::from_folders(
            &units.iter().map(|(r, _)| r.clone()).collect::<Vec<_>>(),
            repo_name,
        )
    };
    let targets = match api_ref.and_then(|a| a.targets(scope.symlinks_keep).ok()) {
        Some(list) if !list.is_empty() => {
            let t = Targets::from_cmake(list, &scope);
            let outside = units
                .iter()
                .filter(|(r, _)| !t.by_file.contains_key(r))
                .count();
            if outside == 0 { t } else { folders() }
        }
        _ => folders(),
    };
    let project = tests_api::Project::read_with(api_dir.as_deref(), api_ref, &scope);
    scope.public = project.public_paths();
    let unit_owners: Vec<Vec<usize>> = units
        .iter()
        .map(|(r, u)| unit_owners_of(&targets, &scope, r, u, repo_name))
        .collect();
    let skip_ir = project.ir_skip_units(&targets, &unit_owners);
    Ok(InspectInputs {
        units,
        scope,
        skip_ir,
        api_dir,
    })
}

fn phase_start(progress: Option<&ProgressSink>, name: &str) {
    if let Some(p) = progress {
        p.phase_start(name);
    }
}

/// [`phase`], told to `progress` too.
fn phase_end(
    timings: &mut Vec<PhaseTiming>,
    progress: Option<&ProgressSink>,
    name: &str,
    wall: std::time::Duration,
) {
    phase(timings, name, wall);
    last_phase_ended(timings, progress);
}

/// Tells `progress` of the phase timed last: "compdb" is timed around [`Inputs::select`].
fn last_phase_ended(timings: &[PhaseTiming], progress: Option<&ProgressSink>) {
    if let (Some(p), Some(timing)) = (progress, timings.last()) {
        p.phase_end(timing);
    }
}

/// One load of libclang for what the units need of it.
fn probe(scope: &mut Scope, units: &[(String, Unit)]) -> anyhow::Result<LibclangInfo> {
    let sample = (scope.vfs_overlay.is_some()).then(|| {
        units.iter().map(|(_, u)| u).find(|u| {
            let args = parse::clang_args_for_scope(u, scope);
            !parse::is_c(&u.file, &args) && parse::uses_default_cxx_stdlib(&args)
        })
    });
    let (libclang, ()) = probe_libclang_then(|clang| {
        if scope.clang_resource_dir.is_none()
            && parse::needs_resource_dir(clang, &units[0].1, scope.force_cpp)
        {
            scope.clang_resource_dir = parse::detect_resource_dir();
        }
        if let Some(Some(sample)) = sample {
            scope.vfs_cxx_tail = parse::probe_vfs_cxx_tail(clang, sample, scope);
        }
    })
    .map_err(|e| anyhow::anyhow!(e))?;
    Ok(libclang)
}

impl Inputs {
    pub(super) fn select(o: &Options, extra: &Extra) -> anyhow::Result<Self> {
        phase_start(extra.progress, "compdb");
        let mut inputs = Self::read(o, extra)?;
        inputs.libclang = probe(&mut inputs.scope, &inputs.units)?;
        Ok(inputs)
    }

    /// [`Self::select`] without libclang: what it says of itself and of the scope is not known.
    fn read(o: &Options, extra: &Extra) -> anyhow::Result<Self> {
        let max_rss = extra.max_rss.filter(|_| cfg!(target_os = "linux"));
        if max_rss != extra.max_rss {
            eprintln!("WARN  --max-rss는 Linux에서만 지원되어 무시됩니다");
        }
        let (scope, overlay_vfs, path_map, cpp) = configure(&o.dir, o.config, extra)?;
        let costs = CostProfile::read(&extra.cost_profiles)?;
        let root = &scope.root;
        let given = o
            .compile_commands
            .clone()
            .or_else(|| cpp.compile_commands.as_ref().map(|c| root.join(c)));
        let (cc, cmake_build) = match compdb::find(root, given.as_deref())? {
            Some(p) => (p, extra.cmake_build.clone()),
            None if extra.no_cmake => bail!("--no-cmake: compile_commands.json 필요"),
            None if root.join("CMakeLists.txt").is_file() => {
                let build = compdb::build_dir(root, cpp.build_dir.as_deref().map(Path::new))?;
                let cc = compdb::cmake_configure(root, &build, &cpp.cmake_args)?;
                (cc, Some(build))
            }
            None => bail!(
                "{}에 compile_commands.json도 CMakeLists.txt도 없음. CMake가 아니면 bear -- make 같은 도구로 컴파일 명령을 만들고 --compile-commands로 줄 것",
                root.display()
            ),
        };
        // the File API reply next to the compile commands (CMake's build folder)
        let build_of_cc = cc.parent().map(Path::to_path_buf);
        let api_dir = cmake_build.clone().or(build_of_cc);
        let mut skipped_unit_files = Vec::new();
        let (units, skipped) = read_units(
            &cc,
            &scope,
            &path_map,
            cmake_build.as_deref(),
            extra.collect_coverage.then_some(&mut skipped_unit_files),
        )?;
        Ok(Self {
            scope,
            overlay_vfs,
            cc,
            cmake_build,
            api_dir,
            units,
            skipped,
            skipped_unit_files,
            collect_coverage: extra.collect_coverage,
            no_cmake: extra.no_cmake,
            cache_errors: extra.cache_errors,
            max_rss,
            cpp,
            libclang: LibclangInfo { path: None, abi: 0 },
            costs,
            cost_profile_out: extra.cost_profile_out.clone(),
        })
    }

    /// The targets that compile each unit, and the units parsed without IR, over all the units,
    /// so that a shard has the keys and the PCHs of an unsharded build. Puts the project's public
    /// paths into the scope, as a build's cache keys have them.
    fn owners(&mut self, top: &str) -> anyhow::Result<(Vec<Vec<usize>>, Vec<bool>)> {
        let api = (self.api_dir.as_deref())
            .map(compdb::SharedFileApi::read)
            .transpose()
            .map(Option::flatten);
        let (targets, _) = self.targets(top, api.as_ref().map(Option::as_ref))?;
        let api_ref = api.as_ref().ok().and_then(Option::as_ref);
        let project = tests_api::Project::read_with(self.api_dir.as_deref(), api_ref, &self.scope);
        self.scope.public = project.public_paths();
        let unit_owners: Vec<Vec<usize>> = (self.units.iter())
            .map(|(r, u)| unit_owners_of(&targets, &self.scope, r, u, top))
            .collect();
        let skip_ir = project.ir_skip_units(&targets, &unit_owners);
        Ok((unit_owners, skip_ir))
    }

    pub(super) fn warm(
        mut self,
        o: &Options,
        (k, n, by): (usize, usize, ShardBy),
        cache: &cache::Cache,
        diagnostics_out: Option<&Path>,
        progress: Option<&crate::progress::ProgressSink>,
        timings: Vec<PhaseTiming>,
    ) -> anyhow::Result<Built> {
        last_phase_ended(&timings, progress);
        let (unit_owners, skip_ir) = self.owners(&o.repo.name)?;
        let of = |shard: Vec<usize>| (0..shard.len()).filter(|&i| shard[i] == k).collect();
        let units: Vec<usize> = match by {
            ShardBy::Mod => (k..self.units.len()).step_by(n).collect(),
            ShardBy::Group => of(group_shards(&groups_of(&unit_owners), n)),
            ShardBy::Cost => of(cost::cost_shards(&self.costs.weights(&self.units), n)),
            ShardBy::Block => {
                let (lo, hi) = cost::block_range(&self.units, &self.costs, k, n);
                (lo..hi).collect()
            }
        };
        let outs = (diagnostics_out, progress);
        self.fill(o, cache, skip_ir, outs, timings, |filler| {
            filler.parse(&units, None).map(drop)
        })
    }

    /// Parses a contiguous `--shard-by block` shard, gathers its partial state into `gather_out`
    /// (`SG01`), and fills `cache`. Returns an empty atlas.
    pub(super) fn warm_gather(
        mut self,
        o: &Options,
        (k, n): (usize, usize),
        extra: &Extra,
        cache: &cache::Cache,
        gather_out: &Path,
        mut timings: Vec<PhaseTiming>,
    ) -> anyhow::Result<Built> {
        last_phase_ended(&timings, extra.progress);
        phase_start(extra.progress, "parse");
        let t = Instant::now();
        let api = (self.api_dir.as_deref())
            .map(compdb::SharedFileApi::read)
            .transpose()
            .map(Option::flatten);
        let (targets, _) = self.targets(&o.repo.name, api.as_ref().map(Option::as_ref))?;
        let api_ref = api.as_ref().ok().and_then(Option::as_ref);
        let project = tests_api::Project::read_with(self.api_dir.as_deref(), api_ref, &self.scope);
        drop(api);
        self.scope.public = project.public_paths();
        let unit_owners: Vec<Vec<usize>> = (self.units.iter())
            .map(|(r, u)| unit_owners_of(&targets, &self.scope, r, u, &o.repo.name))
            .collect();
        let groups = groups_of(&unit_owners);
        let multi_variant_files = multi_variant_files_of(&self.units);
        let skip_ir = project.ir_skip_units(&targets, &unit_owners);
        let (lo, hi) = cost::block_range(&self.units, &self.costs, k, n);
        let plain: Vec<Unit> = self.units.iter().map(|(_, u)| u.clone()).collect();
        let jobs = o.jobs.clamp(1, (hi - lo).max(1));
        let mut session = cache.session(&self.scope, self.cmake_build.as_deref());
        session.collect_coverage = self.collect_coverage;
        session.cache_errors = self.cache_errors;
        let coverage = self
            .collect_coverage
            .then(|| CoverageScope::of(&self.scope));
        let gather = Gather::new(
            unit_owners.clone(),
            groups.clone(),
            multi_variant_files.clone(),
        )
        .with_coverage(coverage)
        .with_diagnostics(Some(Diagnostics::default()))
        .with_file_api(project.file_api);
        let (gathered, stamps, run) = shard_gather::gather_slice_with_progress(
            &mut session,
            &self.scope,
            (&plain, &skip_ir),
            (jobs, o.worker, self.max_rss),
            (lo, hi),
            gather,
            extra.progress,
        )?;
        if let Some(path) = extra.diagnostics_out {
            let lines = gathered
                .diagnostics
                .as_ref()
                .map_or(&[][..], |d| d.lines.as_slice());
            std::fs::write(path, lines)
                .with_context(|| format!("진단 출력 {} 쓰기 실패", path.display()))?;
        }
        let mut report = gathered.report.clone();
        let ctx = shard_gather::ShardContext {
            cdb_context_hash: shard_gather::context_hash(
                &unit_owners,
                &groups,
                &multi_variant_files,
                project.file_api,
                &skip_ir,
                extra.no_code,
                cache.salt_hash(),
            ),
            source_root: shard_source_root(&self.scope, self.cmake_build.as_deref()),
            total_units: self.units.len(),
            file_api: project.file_api,
            has_coverage: self.collect_coverage,
            has_diagnostics: true,
        };
        shard_gather::write_shard_gather(gather_out, &ctx, (lo, hi), stamps, gathered)?;
        if let Some(path) = &self.cost_profile_out {
            let slice = (lo..hi).map(|i| {
                (
                    &self.units[i],
                    run.unit_timings.get(i).and_then(Option::as_ref),
                )
            });
            costs_of(&self.scope, slice).write(path)?;
        }
        phase_end(&mut timings, extra.progress, "parse", t.elapsed());
        let times = vec![("파싱", t.elapsed().as_secs_f64())];
        report.translation_units = hi - lo;
        report.compile_commands = self.cc.display().to_string();
        report.skipped_units = self.skipped;
        report.skipped_unit_files = self.skipped_unit_files;
        report.jobs = jobs;
        report.cache = Some(session.finish());
        report.pch = run.pch_stats;
        report.timings = timings;
        report.peak_rss_bytes = current_peak_rss_bytes();
        report.worker_peak_rss_bytes = run.worker_peak_rss;
        report.libclang_path = self.libclang.path;
        report.libclang_abi = Some(self.libclang.abi);
        Ok(empty_built(o, report, times))
    }

    /// Parses units into `cache` beside the other builds that share the work queue `dir`
    /// (`--shard-queue`), until none is left that no build has done or claimed. An empty atlas.
    pub(super) fn queue(
        mut self,
        o: &Options,
        (dir, reclaim): (&Path, bool),
        cache: &cache::Cache,
        diagnostics_out: Option<&Path>,
        progress: Option<&crate::progress::ProgressSink>,
        timings: Vec<PhaseTiming>,
    ) -> anyhow::Result<Built> {
        last_phase_ended(&timings, progress);
        let (_, skip_ir) = self.owners(&o.repo.name)?;
        let weights = self.costs.weights(&self.units);
        let plan = self.queue_plan(cache, &skip_ir, &weights)?;
        if reclaim {
            queue::reclaim(dir, &plan)?;
        }
        let order = queue::join(dir, plan)?;
        let mean = weights.iter().sum::<u64>() / weights.len().max(1) as u64;
        let outs = (diagnostics_out, progress);
        self.fill(o, cache, skip_ir, outs, timings, |filler| {
            let drained = queue::drain(dir, &order, |u| weights[u] > mean, filler)?;
            eprintln!(
                "[cpp] --shard-queue: 완료 {}, 이미 캐시에 있음 {}, 다른 빌드가 맡음 {}, 저장 안 됨 {}",
                drained.completed, drained.skipped, drained.claimed, drained.failed
            );
            Ok(())
        })
    }

    fn queue_plan(
        &self,
        cache: &cache::Cache,
        skip_ir: &[bool],
        weights: &[u64],
    ) -> anyhow::Result<queue::Plan> {
        // the folder has one name for all the builds once it is there
        std::fs::create_dir_all(cache.dir())
            .with_context(|| format!("캐시 폴더 {} 만들기 실패", cache.dir().display()))?;
        let keys: Vec<String> = (self.units.iter())
            .map(|(rel, unit)| cost::unit_key(rel, unit))
            .collect();
        // without what differs by checkout or process
        let scope = Scope {
            root: PathBuf::new(),
            vfs_overlay: None,
            vfs_cxx_tail: Vec::new(),
            ..self.scope.clone()
        };
        let mut search_env = BTreeMap::new();
        for (_, unit) in &self.units {
            for (k, v) in pch::search_env(&unit.args) {
                search_env.insert(k, v);
            }
        }
        let options = serde_json::to_string(&(scope, skip_ir, self.cache_errors, search_env))?;
        Ok(queue::Plan {
            schema: queue::SCHEMA.into(),
            cdb_hash: hex16(keys.iter().map(String::as_str)),
            options_hash: hex16([options.as_str()]),
            cache_salt_hash: cache::hex(&cache.salt_hash()),
            cache_dir_canon: paths::canonical(cache.dir()).display().to_string(),
            order: cost::costliest_first(weights),
        })
    }

    /// Fills `cache` with the units `work` has parsed, keeping of each what its head says. An
    /// empty atlas.
    fn fill(
        self,
        o: &Options,
        cache: &cache::Cache,
        skip_ir: Vec<bool>,
        (diagnostics_out, progress): (Option<&Path>, Option<&ProgressSink>),
        mut timings: Vec<PhaseTiming>,
        work: impl FnOnce(&mut Filler) -> anyhow::Result<()>,
    ) -> anyhow::Result<Built> {
        phase_start(progress, "parse");
        let t = Instant::now();
        let all: Vec<Unit> = self.units.iter().map(|(_, u)| u.clone()).collect();
        let mut session = cache.session(&self.scope, self.cmake_build.as_deref());
        session.collect_coverage = self.collect_coverage;
        session.cache_errors = self.cache_errors;
        let mut filler = Filler {
            o,
            scope: &self.scope,
            all: &all,
            skip_ir: &skip_ir,
            max_rss: self.max_rss,
            progress,
            session,
            diagnostics: diagnostics_out.map(create_diagnostics).transpose()?,
            report: BuildReport {
                compile_commands: self.cc.display().to_string(),
                skipped_units: self.skipped,
                skipped_unit_files: self.skipped_unit_files,
                jobs: 1,
                ..Default::default()
            },
            pch_groups: BTreeMap::new(),
            parsed: Vec::new(),
        };
        work(&mut filler)?;
        let Filler {
            session,
            diagnostics,
            mut report,
            parsed,
            ..
        } = filler;
        if let (Some(out), Some(path)) = (diagnostics, diagnostics_out) {
            out.finish(path)?;
        }
        phase_end(&mut timings, progress, "parse", t.elapsed());
        let times = vec![("파싱", t.elapsed().as_secs_f64())];
        if let Some(path) = &self.cost_profile_out {
            let parsed = (parsed.iter()).map(|(i, record)| (&self.units[*i], record.as_ref()));
            costs_of(&self.scope, parsed).write(path)?;
        }
        report.cache = Some(session.finish());
        report.timings = timings;
        report.peak_rss_bytes = current_peak_rss_bytes();
        report.libclang_path = self.libclang.path;
        report.libclang_abi = Some(self.libclang.abi);
        Ok(empty_built(o, report, times))
    }

    /// What a build of the units would take ([`estimate_cpp`]).
    fn estimate(
        mut self,
        o: &Options,
        cache: Option<&cache::Cache>,
    ) -> anyhow::Result<EstimateReport> {
        let fresh = costs_of(&self.scope, self.units.iter().map(|u| (u, None)));
        // the measured times of the units there are
        let mut costs = std::mem::take(&mut self.costs);
        costs.units.retain(|key, _| fresh.units.contains_key(key));
        costs.merge(fresh);
        if let Some(path) = &self.cost_profile_out {
            costs.write(path)?;
        }
        let mut report = EstimateReport::new(&costs, self.units.len(), self.skipped);
        // the cache's keys hold what libclang says of the scope
        if let Some(cache) = cache
            && probe(&mut self.scope, &self.units).is_ok()
        {
            let (_, skip_ir) = self.owners(&o.repo.name)?;
            let mut session = cache.session(&self.scope, self.cmake_build.as_deref());
            session.cache_errors = self.cache_errors;
            let units: Vec<(&Unit, bool)> =
                (self.units.iter().map(|(_, u)| u)).zip(skip_ir).collect();
            let share = units.len().div_ceil(o.jobs.max(1)).max(1);
            let look = |units: &[(&Unit, bool)]| {
                let found = units
                    .iter()
                    .filter_map(|(u, s)| session.probe_unit_meta(u, *s));
                found.fold((0, 0), |(n, bytes), p| (n + 1, bytes + p.payload_bytes))
            };
            let (hits, bytes) = std::thread::scope(|s| {
                let threads: Vec<_> = units.chunks(share).map(|c| s.spawn(|| look(c))).collect();
                (threads.into_iter())
                    .map(|t| t.join().expect("a cache lookup does not panic"))
                    .fold((0, 0), |(n, b), (m, c)| (n + m, b + c))
            });
            report.cache_probe = "probed";
            report.meta_hits = Some(hits);
            report.meta_misses = Some(units.len() - hits);
            report.cached_payload_bytes = Some(bytes);
        }
        Ok(report)
    }

    /// Builds the persistent PCHs of the units into the store beside `cache` without parsing
    /// them (`--pch-warm`, M3-D), as a build's parse would: shards of the same cache then take
    /// them. An empty atlas.
    pub(super) fn pch_warm(
        self,
        o: &Options,
        cache: &cache::Cache,
        progress: Option<&crate::progress::ProgressSink>,
        mut timings: Vec<PhaseTiming>,
    ) -> anyhow::Result<Built> {
        last_phase_ended(&timings, progress);
        phase_start(progress, "pch");
        let t = Instant::now();
        let units: Vec<Unit> = self.units.into_iter().map(|(_, u)| u).collect();
        // PCHs are kept beside the cache, but not of files an overlay changes (`parse_cached`)
        let pch_stats = if self.scope.overlay.is_none() {
            let store = cache.pch_store();
            let opts = pch::BuildOpts {
                permits: &pch::Permits::new(o.jobs),
                store: Some(&store),
                worker: o.worker,
                active: None,
                warm_only: true,
                progress,
            };
            Some(pch::build_with_stats(
                &units,
                &self.scope,
                &opts,
                &|_, _| {},
            ))
        } else {
            None
        };
        phase_end(&mut timings, progress, "pch", t.elapsed());
        let report = BuildReport {
            translation_units: units.len(),
            compile_commands: self.cc.display().to_string(),
            skipped_units: self.skipped,
            skipped_unit_files: self.skipped_unit_files,
            jobs: o.jobs.max(1),
            pch: pch_stats,
            timings,
            peak_rss_bytes: current_peak_rss_bytes(),
            libclang_path: self.libclang.path,
            libclang_abi: Some(self.libclang.abi),
            ..Default::default()
        };
        Ok(empty_built(o, report, Vec::new()))
    }

    fn targets(
        &self,
        top: &str,
        api: Result<Option<&compdb::SharedFileApi>, &anyhow::Error>,
    ) -> anyhow::Result<(Targets, Option<String>)> {
        let Self {
            scope,
            units,
            cmake_build,
            cc,
            cpp,
            ..
        } = self;
        let symlinks_keep = scope.symlinks_keep;
        let root = &scope.root;
        let folders = || {
            Targets::from_folders(
                &units.iter().map(|(r, _)| r.clone()).collect::<Vec<_>>(),
                top,
            )
        };
        let mut targets_note = None;
        let targets = if self.no_cmake {
            folders()
        } else if cmake_build.is_some() {
            let api = api.map_err(|e| anyhow::anyhow!("{e:#}"))?;
            match api.map(|a| a.targets(symlinks_keep)).transpose()? {
                Some(list) if !list.is_empty() => Targets::from_cmake(list, scope),
                _ => folders(),
            }
        } else {
            // compile commands made outside: CMake's targets when the repository is a CMake
            // project, else its top folders (C3-2)
            let got = api
                .map_err(|e| format!("{e:#}"))
                .and_then(|a| compdb::targets_for_with_api(root, cc, &cpp.cmake_args, a));
            match got {
                Ok(Some((list, from))) => {
                    let mut t = Targets::from_cmake(list, scope);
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
        Ok((targets, targets_note))
    }

    pub(super) fn finish(
        mut self,
        o: &Options,
        extra: &Extra,
        t: Instant,
        mut timings: Vec<PhaseTiming>,
    ) -> anyhow::Result<Built> {
        last_phase_ended(&timings, extra.progress);
        phase_start(extra.progress, "targets");
        let mut times = Vec::new();
        let t_targets = Instant::now();
        let api = self
            .api_dir
            .as_deref()
            .map(compdb::SharedFileApi::read)
            .transpose()
            .map(Option::flatten);
        let (targets, targets_note) =
            self.targets(&o.repo.name, api.as_ref().map(Option::as_ref))?;
        times.push(("컴파일 명령", t.elapsed().as_secs_f64()));

        let api_ref = api.as_ref().ok().and_then(Option::as_ref);
        let project = tests_api::Project::read_with(self.api_dir.as_deref(), api_ref, &self.scope);
        drop(api);
        // a library in a header the project installs is its own, not vendored (vendored.rs, C3-5)
        self.scope.public = project.public_paths();
        let targets_took = t_targets.elapsed();
        phase_end(&mut timings, extra.progress, "targets", targets_took);
        let t = Instant::now();
        let Parsed {
            gathered,
            jobs,
            cache_stats,
            worker_rss,
            pch_stats,
        } = self.parse(o, extra, (&targets, &project), &mut timings, t)?;
        times.push(("파싱", t.elapsed().as_secs_f64()));

        phase_start(extra.progress, "assemble");
        let t = Instant::now();
        let Self {
            scope,
            overlay_vfs,
            cc,
            cmake_build,
            units,
            skipped,
            libclang,
            ..
        } = self;
        let source = SourceReader::new(&scope.root);
        let read = |rel: &str| read_source(&scope, &source, rel);
        let snapshot = snapshot_of(extra);
        let root_ref = scope.root.as_path();
        let ((mut atlas, tcl, py, mut report), git) = std::thread::scope(|s| {
            let git_handle = (!extra.no_git)
                .then(|| s.spawn(|| atlas_common::source_input::git_state(root_ref)));
            let built = assemble(
                o,
                AssemblyInput {
                    scope: &scope,
                    project: &project,
                    units: &units,
                    read: &read,
                    no_code: extra.no_code,
                },
                targets,
                gathered,
                snapshot,
            );
            let git = git_handle
                .and_then(|h| h.join().ok())
                .unwrap_or((None, atlas_common::source_input::GitState::Unknown));
            (built, git)
        });
        drop(overlay_vfs);
        report.compile_commands = cc.display().to_string();
        let (mut src_input, digests) = source.finish_with_digests_and_git(git);
        atlas.file_hashes = file_hashes(digests, &atlas, &scope.include_roots);
        src_input.snapshot_id = extra.snapshot_id.clone();
        src_input.snapshot_label = extra.snapshot_label.clone();
        report.source_input = Some(src_input);
        report.cmake_build_dir = cmake_build.map(|b| b.display().to_string());
        report.skipped_units = skipped;
        report.skipped_unit_files = self.skipped_unit_files;
        report.targets_note = targets_note;
        report.jobs = jobs;
        report.cache = cache_stats;
        report.pch = pch_stats;
        phase_end(&mut timings, extra.progress, "assemble", t.elapsed());
        report.timings = timings;
        report.peak_rss_bytes = current_peak_rss_bytes();
        report.worker_peak_rss_bytes = worker_rss;
        report.libclang_path = libclang.path;
        report.libclang_abi = Some(libclang.abi);
        times.push(("합치기", t.elapsed().as_secs_f64()));
        Ok(Built {
            atlas,
            tcl,
            py,
            report,
            times,
        })
    }

    fn parse(
        &self,
        o: &Options,
        extra: &Extra,
        (targets, project): (&Targets, &tests_api::Project),
        timings: &mut Vec<PhaseTiming>,
        t: Instant,
    ) -> anyhow::Result<Parsed> {
        let Self {
            scope,
            cmake_build,
            units,
            ..
        } = self;
        let jobs = o.jobs.max(1).min(units.len());
        let plain: Vec<Unit> = units.iter().map(|(_, u)| u.clone()).collect();
        // 17-12: each result is gathered (its definitions merged) as soon as the ones before it are,
        // not after every unit is held
        let unit_owners: Vec<Vec<usize>> = units
            .iter()
            .map(|(r, u)| unit_owners_of(targets, scope, r, u, &o.repo.name))
            .collect();
        let groups = groups_of(&unit_owners);
        let multi_variant_files = multi_variant_files_of(units);
        // the units only tests compile, parsed without IR (C-1)
        let skip_ir = project.ir_skip_units(targets, &unit_owners);
        let mut session = extra
            .cache
            .map(|c| c.session(scope, cmake_build.as_deref()));
        if let Some(s) = session.as_mut() {
            s.collect_coverage = self.collect_coverage;
            s.cache_errors = self.cache_errors;
        }
        let coverage = self.collect_coverage.then(|| CoverageScope::of(scope));
        if !extra.merge_shards.is_empty() {
            phase_start(extra.progress, "gather");
            let cache = extra.cache.context(
                "--merge-shards는 파싱 캐시(--cache-dir)가 필요함 (--no-cache와 함께 쓸 수 없음)",
            )?;
            let shard_files = expand_shard_paths(&extra.merge_shards)?;
            let ctx = shard_gather::ShardContext {
                cdb_context_hash: shard_gather::context_hash(
                    &unit_owners,
                    &groups,
                    &multi_variant_files,
                    project.file_api,
                    &skip_ir,
                    extra.no_code,
                    cache.salt_hash(),
                ),
                source_root: shard_source_root(scope, cmake_build.as_deref()),
                total_units: units.len(),
                file_api: project.file_api,
                has_coverage: self.collect_coverage,
                has_diagnostics: extra.diagnostics_out.is_some(),
            };
            let receiver_diag = extra.diagnostics_out.map(create_diagnostics).transpose()?;
            let receiver = Gather::new(
                unit_owners.clone(),
                groups.clone(),
                multi_variant_files.clone(),
            )
            .with_coverage(coverage.clone())
            .with_diagnostics(receiver_diag)
            .with_file_api(project.file_api);
            let of = shard_gather::MergeUnits {
                units: &plain,
                skip_ir: &skip_ir,
                jobs,
            };
            let mut pch_stats: Option<PchStats> = None;
            let mut pch_groups: BTreeMap<String, (BTreeSet<usize>, bool)> = BTreeMap::new();
            let mut worker_rss: Option<u64> = None;
            let mut regathered_timings: Vec<Option<UnitCostRecord>> = vec![None; units.len()];
            let mut regather = |sess: &mut cache::Session<'_>, range: (usize, usize)| {
                let slice_gather = Gather::new(
                    unit_owners.clone(),
                    groups.clone(),
                    multi_variant_files.clone(),
                )
                .with_coverage(coverage.clone())
                .with_diagnostics(extra.diagnostics_out.map(|_| Diagnostics::default()))
                .with_file_api(project.file_api);
                let slice_jobs = o.jobs.clamp(1, (range.1 - range.0).max(1));
                let (g, _, run) = shard_gather::gather_slice_with_progress(
                    sess,
                    scope,
                    (&plain, &skip_ir),
                    (slice_jobs, o.worker, self.max_rss),
                    range,
                    slice_gather,
                    extra.progress,
                )?;
                worker_rss = worker_rss.max(run.worker_peak_rss);
                merge_pch_groups(&mut pch_groups, run.pch_groups);
                if let Some(stats) = run.pch_stats {
                    match &mut pch_stats {
                        Some(existing) => existing.merge_from(stats),
                        None => pch_stats = Some(stats),
                    }
                    if let Some(p) = pch_stats.as_mut() {
                        apply_pch_group_counts(p, &pch_groups);
                    }
                }
                for (i, slot) in regathered_timings[range.0..range.1].iter_mut().enumerate() {
                    let global = range.0 + i;
                    if let Some(rec) = run.unit_timings.get(global).and_then(Clone::clone) {
                        *slot = Some(rec);
                    }
                }
                Ok(g)
            };
            let sess = session.as_mut().expect("checked above");
            let mut gathered = shard_gather::merge_shard_files(
                receiver,
                &ctx,
                &shard_files,
                sess,
                &of,
                &mut regather,
            )?;
            if let Some(path) = &self.cost_profile_out {
                let items =
                    (units.iter().enumerate()).map(|(i, u)| (u, regathered_timings[i].as_ref()));
                costs_of(scope, items).write(path)?;
            }
            if let (Some(out), Some(path)) = (gathered.diagnostics.take(), extra.diagnostics_out) {
                out.finish(path)?;
            }
            let cache_stats = session.map(cache::Session::finish);
            drop(plain);
            phase_end(timings, extra.progress, "gather", t.elapsed());
            return Ok(Parsed {
                gathered,
                jobs,
                cache_stats,
                worker_rss,
                pch_stats,
            });
        }
        // the results are gathered between the parses: "gather" is the time that took, and
        // "parse" the rest of this step. M3-D: a large build gathers runs of units on threads of
        // their own as they come, merged in order when the parses end; under `--max-rss` one run
        // does, as each holds a table of the shared headers' definitions
        phase_start(extra.progress, "parse");
        phase_start(extra.progress, "gather");
        let runs = if units.len() >= RUN_UNITS && self.max_rss.is_none() {
            jobs.min(4)
        } else {
            1
        };
        let parse = |take: cache::Done<'_, cache::GatheredTu>| {
            let mut order = cache::InOrder::in_runs(runs, units.len(), take);
            order.collect_coverage = self.collect_coverage;
            let out = Out::InOrder(&mut order);
            cache::parse_cached_with_plan_with_progress(
                session.as_mut(),
                scope,
                &plain,
                &skip_ir,
                jobs,
                o.worker,
                None,
                self.max_rss,
                out,
                extra.progress,
            )
        };
        let (mut gathered, parse_run, gather_time) = if runs > 1 {
            let new = || {
                Gather::new(
                    unit_owners.clone(),
                    groups.clone(),
                    multi_variant_files.clone(),
                )
                .with_coverage(coverage.clone())
                .with_diagnostics(extra.diagnostics_out.map(|_| Diagnostics::default()))
                .with_file_api(project.file_api)
            };
            gather::in_runs(runs, units.len(), new, parse)?
        } else {
            let diagnostics = extra.diagnostics_out.map(create_diagnostics).transpose()?;
            gather::one_run(
                Gather::new(unit_owners, groups, multi_variant_files)
                    .with_coverage(coverage)
                    .with_diagnostics(diagnostics)
                    .with_file_api(project.file_api),
                parse,
            )?
        };
        let worker_rss = parse_run.worker_peak_rss;
        let pch_stats = parse_run.pch_stats;
        if let Some(path) = &self.cost_profile_out {
            let record = |i: usize| parse_run.unit_timings.get(i).and_then(Option::as_ref);
            let units = units.iter().enumerate().map(|(i, u)| (u, record(i)));
            costs_of(scope, units).write(path)?;
        }
        if let (Some(out), Some(path)) = (gathered.diagnostics.take(), extra.diagnostics_out) {
            out.finish(path)?;
        }
        let cache_stats = session.map(cache::Session::finish);
        drop(plain);
        let parse_time = t.elapsed().saturating_sub(gather_time);
        phase_end(timings, extra.progress, "parse", parse_time);
        phase_end(timings, extra.progress, "gather", gather_time);
        Ok(Parsed {
            gathered,
            jobs,
            cache_stats,
            worker_rss,
            pch_stats,
        })
    }
}

/// What a build would take, before it parses anything (`--estimate`): from the compile commands,
/// the sources and `--cost-profile`, and from the parse cache when `extra` has one. Only that
/// loads libclang.
pub fn estimate_cpp(o: &Options, extra: &Extra) -> anyhow::Result<EstimateReport> {
    Inputs::read(o, extra)?.estimate(o, extra.cache)
}

/// The cost profile of `units`, each with what its parse told.
fn costs_of<'u>(
    scope: &Scope,
    units: impl Iterator<Item = (&'u (String, Unit), Option<&'u UnitCostRecord>)>,
) -> CostProfile {
    let mut costs = CostProfile::default();
    for ((rel, unit), record) in units {
        costs.add(rel, unit, &source_path(scope, rel), record);
    }
    costs
}

/// Parses units of a build into its cache, some at a time.
struct Filler<'a> {
    o: &'a Options<'a>,
    scope: &'a Scope,
    /// every unit of the build, not this shard's alone
    all: &'a [Unit],
    skip_ir: &'a [bool],
    max_rss: Option<u64>,
    progress: Option<&'a ProgressSink>,
    session: cache::Session<'a>,
    diagnostics: Option<Diagnostics>,
    report: BuildReport,
    /// distinct command-group IDs -> `(global unit indices, any_active)` across batches
    pch_groups: BTreeMap<String, (BTreeSet<usize>, bool)>,
    /// the units parsed so far, by their place in `all`
    parsed: Vec<(usize, Option<UnitCostRecord>)>,
}

impl Filler<'_> {
    /// Parses the units `which` of all, those `force_miss` marks whatever the cache has of them.
    /// Because `PchPlan` is passed over `self.all`, the vectors of [`cache::ParseRun`] are indexed
    /// by global unit index in `self.all`.
    fn parse(
        &mut self,
        which: &[usize],
        force_miss: Option<Vec<bool>>,
    ) -> anyhow::Result<cache::ParseRun> {
        let plain: Vec<Unit> = which.iter().map(|&i| self.all[i].clone()).collect();
        let skip_ir: Vec<bool> = which.iter().map(|&i| self.skip_ir[i]).collect();
        let jobs = self.o.jobs.clamp(1, plain.len().max(1));
        let mut heads: Vec<Option<ReplyHead>> = (0..plain.len()).map(|_| None).collect();
        let collect_coverage = self.session.collect_coverage;
        let diagnostics = &mut self.diagnostics;
        // the heads come in any order: the diagnostics of one wait here for those before it
        let (mut waiting, mut next) = (BTreeMap::new(), 0);
        self.session.force_miss = force_miss;
        // the PCHs are planned over all the units, as an unsharded build or --pch-warm does
        let mut run = cache::parse_cached_with_plan_with_progress(
            Some(&mut self.session),
            self.scope,
            &plain,
            &skip_ir,
            jobs,
            self.o.worker,
            Some(cache::PchPlan {
                units: self.all,
                to_plan: which,
            }),
            self.max_rss,
            Out::Heads(&mut |i, mut h| {
                if !collect_coverage {
                    h.includes = Vec::new();
                }
                let found = std::mem::take(&mut h.diagnostics);
                heads[i] = Some(h);
                if let Some(out) = diagnostics.as_mut() {
                    waiting.insert(i, found);
                    while let Some(found) = waiting.remove(&next) {
                        let h = heads[next].as_ref().expect("came with it");
                        out.unit(&h.file, h.failed.as_deref(), &found);
                        next += 1;
                    }
                }
            }),
            self.progress,
        )?;
        let report = &mut self.report;
        report.translation_units += plain.len();
        report.jobs = report.jobs.max(jobs);
        report.worker_peak_rss_bytes = report.worker_peak_rss_bytes.max(run.worker_peak_rss);
        merge_pch_groups(&mut self.pch_groups, std::mem::take(&mut run.pch_groups));
        if let Some(stats) = run.pch_stats.take() {
            match &mut report.pch {
                Some(existing) => existing.merge_from(stats),
                None => report.pch = Some(stats),
            }
            if let Some(p) = report.pch.as_mut() {
                apply_pch_group_counts(p, &self.pch_groups);
            }
        }
        let coverage = CoverageScope::of(self.scope);
        for h in heads.into_iter().flatten() {
            if collect_coverage {
                report.unit_coverage.push(crate::UnitCoverage::new(
                    &coverage,
                    &h.file,
                    &h.includes,
                    h.failed.is_some(),
                    h.error_count > 0 || h.missing_include,
                ));
            }
            count_failures_fields(
                report,
                &h.file,
                h.failed.as_deref(),
                h.error_count,
                &h.errors,
                &h.error_categories,
            );
        }
        let record = |i: usize| run.unit_timings.get(i).cloned().flatten();
        let parsed = which.iter().map(|&i| (i, record(i)));
        self.parsed.extend(parsed);
        Ok(run)
    }
}

impl queue::Work for Filler<'_> {
    fn stored(&self, unit: usize) -> bool {
        (self.session)
            .verify_unit_payload(&self.all[unit], self.skip_ir[unit])
            .is_some()
    }

    fn run(&mut self, units: &[usize]) -> anyhow::Result<Vec<bool>> {
        // the cache may list results of them that cannot be read
        let run = self.parse(units, Some(vec![true; units.len()]))?;
        let has = |ids: &[Option<[u8; 32]>], i: usize| ids.get(i).is_some_and(Option::is_some);
        Ok(units
            .iter()
            .map(|&unit| {
                has(&run.stored_variants, unit) || has(&run.hit_variants, unit) || self.stored(unit)
            })
            .collect())
    }
}

fn create_diagnostics(path: &Path) -> anyhow::Result<Diagnostics> {
    Diagnostics::create(path).with_context(|| format!("진단 출력 {} 만들기 실패", path.display()))
}

/// An atlas with no functions, of a build that only fills the cache.
fn empty_built(o: &Options, report: BuildReport, times: Vec<(&'static str, f64)>) -> Built {
    Built {
        atlas: Atlas {
            schema: atlas_model::SCHEMA.into(),
            repo: o.repo.clone(),
            index: None,
            snapshot: None,
            compile_config: None,
            surfaces: None,
            refs: None,
            file_hashes: None,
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
    }
}

/// Each unit's shard of `n` by its group (`--shard-by group`, M3-D): the groups, largest first
/// (then by first unit), each to the shard with the fewest units so far (then the lowest); a group
/// larger than a shard's share is cut into runs of that many of its units first.
fn group_shards(groups: &[usize], n: usize) -> Vec<usize> {
    let share = groups.len().div_ceil(n);
    let mut members: Vec<Vec<usize>> = Vec::new();
    for (i, &g) in groups.iter().enumerate() {
        if members.len() <= g {
            members.resize_with(g + 1, Vec::new);
        }
        members[g].push(i);
    }
    let mut runs: Vec<&[usize]> = members.iter().flat_map(|m| m.chunks(share)).collect();
    runs.sort_by_key(|r| (std::cmp::Reverse(r.len()), r[0]));
    let (mut load, mut shard) = (vec![0; n], vec![0; groups.len()]);
    for run in runs {
        let s = (0..n).min_by_key(|&s| (load[s], s)).unwrap_or(0);
        load[s] += run.len();
        run.iter().for_each(|&i| shard[i] = s);
    }
    shard
}

/// The units from which a build with several jobs gathers runs of units beside each other (M3-D).
const RUN_UNITS: usize = 32;

/// The targets compiling each unit variant: its group, numbered as they first come (C-1).
fn groups_of(unit_owners: &[Vec<usize>]) -> Vec<usize> {
    let mut sets: HashMap<&[usize], usize> = HashMap::new();
    (unit_owners.iter())
        .map(|owners| {
            let n = sets.len();
            *sets.entry(owners.as_slice()).or_insert(n)
        })
        .collect()
}

/// Repository file `rel` as the assembly reads it, through the overlay and the include roots.
fn read_source(scope: &Scope, source: &SourceReader, rel: &str) -> Option<String> {
    source.read_from(rel, &source_path(scope, rel))
}

fn source_path(scope: &Scope, rel: &str) -> PathBuf {
    vfs::resolve_relative(
        &scope.root,
        scope.overlay.as_deref(),
        &scope.include_roots,
        rel,
    )
}

fn snapshot_of(extra: &Extra) -> Option<SnapshotMeta> {
    extra.snapshot_id.as_ref().map(|id| SnapshotMeta {
        id: id.clone(),
        label: extra.snapshot_label.clone(),
        tool_version: Some(env!("CARGO_PKG_VERSION").into()),
    })
}

fn merge_pch_groups(
    into: &mut BTreeMap<String, (BTreeSet<usize>, bool)>,
    batch: BTreeMap<String, (BTreeSet<usize>, bool)>,
) {
    for (id, (units, active)) in batch {
        let entry = into.entry(id).or_default();
        entry.0.extend(units);
        entry.1 |= active;
    }
}

fn apply_pch_group_counts(
    stats: &mut PchStats,
    groups: &BTreeMap<String, (BTreeSet<usize>, bool)>,
) {
    stats.groups_total = groups.len();
    stats.groups_active = groups.values().filter(|(_, active)| *active).count();
    stats.groups_singleton = groups.values().filter(|(u, _)| u.len() == 1).count();
}

/// Normalized checkout root and optional CMake build folder recorded in `SG01` headers so a
/// shard produced in another checkout is regathered from the cross-checkout `.r28` cache.
fn shard_source_root(scope: &Scope, cmake_build: Option<&Path>) -> String {
    let root = paths::normalize(&scope.root.to_string_lossy());
    let build = cmake_build
        .map(|b| paths::normalize(&scope.normalize(b).to_string_lossy()))
        .unwrap_or_default();
    format!("{root}\0{build}")
}

/// Relative file paths that appear in more than one compile command variant.
fn multi_variant_files_of(units: &[(String, Unit)]) -> HashSet<String> {
    let mut file_counts: HashMap<&str, usize> = HashMap::new();
    for (r, _) in units {
        *file_counts.entry(r.as_str()).or_default() += 1;
    }
    file_counts
        .into_iter()
        .filter(|&(_, n)| n > 1)
        .map(|(f, _)| f.to_string())
        .collect()
}

/// Expands `--merge-shards` arguments: regular files are kept as given, and directories yield their
/// `.sg01` regular files in sorted order.
fn expand_shard_paths(inputs: &[PathBuf]) -> anyhow::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for path in inputs {
        let meta = std::fs::metadata(path)
            .with_context(|| format!("--merge-shards {} 읽기 실패", path.display()))?;
        if meta.is_dir() {
            let mut dir_files = Vec::new();
            for entry in std::fs::read_dir(path)
                .with_context(|| format!("--merge-shards 폴더 {} 읽기 실패", path.display()))?
            {
                let entry = entry?;
                let p = entry.path();
                if entry.file_type()?.is_file()
                    && p.extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("sg01"))
                {
                    dir_files.push(p);
                }
            }
            dir_files.sort();
            if dir_files.is_empty() {
                bail!(
                    "--merge-shards 폴더 {}에 .sg01 샤드 파일이 없음",
                    path.display()
                );
            }
            files.extend(dir_files);
        } else {
            files.push(path.clone());
        }
    }
    if files.is_empty() {
        bail!("--merge-shards에 샤드 파일이 없음");
    }
    Ok(files)
}

struct Parsed {
    gathered: Gather,
    jobs: usize,
    cache_stats: Option<cache::Stats>,
    worker_rss: Option<u64>,
    pch_stats: Option<PchStats>,
}

/// `Atlas.fileHashes`: the digests of the files the build read that define its functions, the
/// include roots' files left out. None when a file changed while it was read.
fn file_hashes(
    digests: Option<std::collections::BTreeMap<String, String>>,
    atlas: &atlas_model::schema::Atlas,
    include_roots: &[(Option<String>, std::path::PathBuf)],
) -> Option<std::collections::BTreeMap<String, String>> {
    let files: std::collections::HashSet<&str> = atlas
        .base
        .functions
        .iter()
        .map(|f| f.file.as_str())
        .collect();
    let roots: Vec<String> = (include_roots.iter())
        .map(|(label, dir)| format!("{}/", vfs::include_root_prefix(label.as_deref(), dir)))
        .collect();
    let mut digests = digests?;
    digests.retain(|path, _| {
        files.contains(path.as_str()) && !roots.iter().any(|r| path.starts_with(r.as_str()))
    });
    (!digests.is_empty()).then_some(digests)
}

#[cfg(test)]
mod tests {
    use super::{estimate_cpp, group_shards};
    use crate::cache::Cache;
    use crate::{BuildReport, Extra, Options};
    use atlas_common::config::Config;
    use atlas_model::schema::{BaseCommit, Repo};
    use std::path::{Path, PathBuf};

    const UNITS: usize = 6;

    /// A repository of `UNITS` C files with one header, and its compile commands.
    fn project(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("atlas-fill-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let root = crate::paths::canonical(&root);
        std::fs::write(root.join("h.h"), "int h(void);\n").unwrap();
        let entries: Vec<_> = (0..UNITS)
            .map(|i| {
                let name = format!("u{i}.c");
                let text = format!("#include \"h.h\"\nint f{i}(void) {{ return h(); }}\n");
                std::fs::write(root.join(&name), text).unwrap();
                serde_json::json!({"directory": root, "file": name, "arguments": ["clang", "-c", name]})
            })
            .collect();
        let db = serde_json::to_vec(&entries).unwrap();
        std::fs::write(root.join("compile_commands.json"), db).unwrap();
        root
    }

    fn with_options<T>(root: &Path, f: impl FnOnce(&Options) -> T) -> T {
        f(&Options {
            dir: root.to_path_buf(),
            compile_commands: None,
            jobs: 1,
            worker: None,
            repo: Repo {
                name: "fill".into(),
                badge: None,
                example: None,
                version: None,
                lang: None,
                library: None,
            },
            commit: BaseCommit {
                sha: "WORKTREE".into(),
                title: None,
                pr: None,
                merged_at: None,
            },
            config: &Config::default(),
        })
    }

    fn queue(root: &Path, extra: &Extra) -> anyhow::Result<BuildReport> {
        let dir = root.join("queue");
        let with_queue = Extra {
            cache: extra.cache,
            no_ir: extra.no_ir,
            shard_queue: Some(dir),
            reclaim_claims: extra.reclaim_claims,
            ..Extra::default()
        };
        with_options(root, |o| {
            crate::build_with(o, &with_queue).map(|b| b.report)
        })
    }

    /// The entries of the cache, in order.
    fn entries(cache: &Path) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = (std::fs::read_dir(cache).unwrap())
            .map(|d| d.unwrap().path())
            .filter(|d| d.is_dir()) // not .cache-meta.json
            .flat_map(|d| std::fs::read_dir(d).unwrap())
            .map(|f| f.unwrap().path())
            .collect();
        files.sort();
        files
    }

    #[test]
    fn builds_on_one_queue_store_every_unit_once_and_parse_a_spoiled_result_again() {
        let root = project("queue");
        let dir = root.join("cache");
        let cache = Cache::open(&dir).unwrap();
        let extra = Extra {
            cache: Some(&cache),
            ..Extra::default()
        };
        let stored: usize = std::thread::scope(|s| {
            let builds = [0, 1].map(|_| s.spawn(|| queue(&root, &extra).unwrap()));
            let stats = builds.map(|b| b.join().unwrap().cache.unwrap());
            stats.iter().map(|s| s.stored).sum()
        });
        assert_eq!((stored, entries(&dir).len()), (UNITS, UNITS));
        assert_eq!(
            std::fs::read_dir(root.join("queue/claims"))
                .unwrap()
                .count(),
            0
        );

        // the entry still lists the result, but its bytes cannot be read
        let spoiled = &entries(&dir)[0];
        let mut bytes = std::fs::read(spoiled).unwrap();
        let at = bytes.len() - 40;
        bytes[at..].fill(0xff);
        std::fs::write(spoiled, bytes).unwrap();
        let again = queue(&root, &extra).unwrap();
        let stats = again.cache.unwrap();
        assert_eq!(
            (again.translation_units, stats.parsed, stats.stored),
            (1, 1, 1)
        );
        assert_eq!(queue(&root, &extra).unwrap().translation_units, 0);

        // another build's options
        let other = Extra {
            no_ir: true,
            cache: Some(&cache),
            ..Extra::default()
        };
        let e = queue(&root, &other).unwrap_err().to_string();
        assert!(e.contains("optionsHash"), "{e}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_unit_not_stored_keeps_its_claim_until_it_is_reclaimed() {
        let root = project("claim");
        let source = std::fs::read(root.join("u0.c")).unwrap();
        std::fs::write(root.join("u0.c"), "#include \"gone.h\"\n").unwrap();
        let cache = Cache::open(&root.join("cache")).unwrap();
        let run = |reclaim_claims| {
            let extra = Extra {
                cache: Some(&cache),
                reclaim_claims,
                ..Extra::default()
            };
            let stats = queue(&root, &extra).unwrap().cache.unwrap();
            (stats.stored, stats.not_stored)
        };
        assert_eq!(run(false), (UNITS - 1, 1));
        assert!(root.join("queue/claims/0.claim").exists());
        std::fs::write(root.join("u0.c"), source).unwrap();
        assert_eq!(run(false), (0, 0));
        assert_eq!(run(true), (1, 0));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_estimate_counts_the_units_and_looks_in_the_cache_it_is_given() {
        let root = project("estimate");
        let out = root.join("costs.json");
        let estimate = |extra: &Extra| with_options(&root, |o| estimate_cpp(o, extra)).unwrap();
        let cold = estimate(&Extra {
            cost_profile_out: Some(out.clone()),
            ..Extra::default()
        });
        assert_eq!((cold.total_units, cold.skipped_units), (UNITS, 0));
        assert_eq!((cold.cache_probe, cold.meta_hits), ("unprobed", None));
        // each has one include, and is short
        assert_eq!(
            (cold.heuristic_cost, cold.estimated_parse_ms),
            (21 * UNITS as u64, None)
        );

        let mut costs: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
        for cost in costs["units"].as_object_mut().unwrap().values_mut().take(2) {
            assert!(cost["parseMs"].is_null() && cost["cacheHit"] == false);
            cost["parseMs"] = 50.into();
        }
        std::fs::write(&out, costs.to_string()).unwrap();
        let cache = Cache::open(&root.join("cache")).unwrap();
        let shard = Extra {
            cache: Some(&cache),
            shard: Some((0, 3)),
            ..Extra::default()
        };
        with_options(&root, |o| crate::build_with(o, &shard)).unwrap();
        let warm = estimate(&Extra {
            cache: Some(&cache),
            cost_profiles: vec![out],
            ..Extra::default()
        });
        assert_eq!(
            (warm.measured_units, warm.estimated_parse_ms),
            (2, Some(300))
        );
        let probed = (warm.cache_probe, warm.meta_hits, warm.meta_misses);
        assert_eq!(probed, ("probed", Some(2), Some(UNITS - 2)));
        assert!(warm.cached_payload_bytes > Some(0));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn group_shards_put_the_largest_groups_first_on_the_emptiest_shards() {
        // group 0 (units 0, 1, 2, 6) is cut at a shard's share (three): runs 0-2 and 6
        let groups = [0, 0, 0, 1, 1, 2, 0, 3];
        assert_eq!(group_shards(&groups, 3), [0, 0, 0, 1, 1, 2, 2, 1]);
        // one shard has them all; more shards than units leave the last ones empty
        assert_eq!(group_shards(&groups, 1), [0; 8]);
        assert_eq!(group_shards(&[0, 1], 4), [0, 1]);
        assert_eq!(group_shards(&[], 2), Vec::<usize>::new());
    }
}
