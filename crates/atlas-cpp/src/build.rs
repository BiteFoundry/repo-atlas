use crate::assembly::AssemblyInput;
use crate::gather::{self, Gather, count_failures_fields};
use crate::parse::{Scope, Unit};
use crate::report::{CoverageScope, Diagnostics, current_peak_rss_bytes, phase};
use crate::targets::unit_owners_of;
use crate::worker::{Out, ReplyHead};
use crate::{
    BuildReport, Built, Extra, LibclangInfo, Options, PhaseTiming, ShardBy, Targets, assemble,
    cache, compdb, parse, paths, pch, probe_libclang_then, tests_api, vfs,
};
use anyhow::{Context, bail};
use atlas_common::source_input::SourceReader;
use atlas_model::schema::{Atlas, Base, SnapshotMeta};
use std::collections::{BTreeMap, HashMap, HashSet};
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
        let max_rss = extra.max_rss.filter(|_| cfg!(target_os = "linux"));
        if max_rss != extra.max_rss {
            eprintln!("WARN  --max-rss는 Linux에서만 지원되어 무시됩니다");
        }
        let (mut scope, overlay_vfs, path_map, cpp) = configure(&o.dir, o.config, extra)?;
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
        let libclang = probe(&mut scope, &units)?;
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
            libclang,
        })
    }

    pub(super) fn warm(
        self,
        o: &Options,
        (k, n, by): (usize, usize, ShardBy),
        cache: &cache::Cache,
        diagnostics_out: Option<&Path>,
        mut timings: Vec<PhaseTiming>,
    ) -> anyhow::Result<Built> {
        // the units' targets and what CMake says, as a build reads them: the units it parses
        // without IR have keys of their own
        let api = (self.api_dir.as_deref())
            .map(compdb::SharedFileApi::read)
            .transpose()
            .map(Option::flatten);
        let (targets, _) = self.targets(&o.repo.name, api.as_ref().map(Option::as_ref))?;
        let api_ref = api.as_ref().ok().and_then(Option::as_ref);
        let project = tests_api::Project::read_with(self.api_dir.as_deref(), api_ref, &self.scope);
        drop(api);
        let Self {
            scope,
            cc,
            cmake_build,
            units,
            skipped,
            libclang,
            ..
        } = self;
        let mut times = Vec::new();
        // the scope of an unsharded build's cache keys: the public paths, not the targets
        let scope = Scope {
            public: project.public_paths(),
            ..scope
        };
        let unit_owners: Vec<Vec<usize>> = (units.iter())
            .map(|(r, u)| unit_owners_of(&targets, &scope, r, u, &o.repo.name))
            .collect();
        let skip_ir = project.ir_skip_units(&targets, &unit_owners);
        // the plan over all the units, before this shard's are taken
        let plan = (by == ShardBy::Group).then(|| group_shards(&groups_of(&unit_owners), n));
        // the shard plans its PCHs over all the units, as an unsharded build or --pch-warm does
        let all_units: Vec<Unit> = units.into_iter().map(|(_, u)| u).collect();
        let shard_to_all: Vec<usize> = (0..all_units.len())
            .filter(|&i| plan.as_ref().map_or(i % n, |p| p[i]) == k)
            .collect();
        let plain: Vec<Unit> = shard_to_all.iter().map(|&i| all_units[i].clone()).collect();
        let skip_ir: Vec<bool> = shard_to_all.iter().map(|&i| skip_ir[i]).collect();
        let jobs = o.jobs.clamp(1, plain.len().max(1));
        let mut report = BuildReport {
            translation_units: plain.len(),
            compile_commands: cc.display().to_string(),
            skipped_units: skipped,
            skipped_unit_files: self.skipped_unit_files,
            jobs,
            ..Default::default()
        };
        let t = Instant::now();
        let mut session = cache.session(&scope, cmake_build.as_deref());
        session.collect_coverage = self.collect_coverage;
        session.cache_errors = self.cache_errors;
        let mut heads: Vec<Option<ReplyHead>> = (0..plain.len()).map(|_| None).collect();
        let mut diagnostics = diagnostics_out.map(create_diagnostics).transpose()?;
        // the heads come in any order: the diagnostics of one wait here for those before it
        let (mut waiting, mut next) = (BTreeMap::new(), 0);
        let parse_run = cache::parse_cached_with_plan(
            Some(&mut session),
            &scope,
            &plain,
            &skip_ir,
            jobs,
            o.worker,
            Some(cache::PchPlan {
                units: &all_units,
                to_plan: &shard_to_all,
            }),
            self.max_rss,
            Out::Heads(&mut |i, mut h| {
                if !self.collect_coverage {
                    h.includes = Vec::new();
                }
                let found = std::mem::take(&mut h.diagnostics);
                heads[i] = Some(h);
                if let Some(out) = &mut diagnostics {
                    waiting.insert(i, found);
                    while let Some(found) = waiting.remove(&next) {
                        let h = heads[next].as_ref().expect("came with it");
                        out.unit(&h.file, h.failed.as_deref(), &found);
                        next += 1;
                    }
                }
            }),
        )?;
        let worker_rss = parse_run.worker_peak_rss;
        if let (Some(out), Some(path)) = (diagnostics, diagnostics_out) {
            out.finish(path)?;
        }
        let coverage = CoverageScope::of(&scope);
        for h in heads.into_iter().flatten() {
            if self.collect_coverage {
                report.unit_coverage.push(crate::UnitCoverage::new(
                    &coverage,
                    &h.file,
                    &h.includes,
                    h.failed.is_some(),
                    h.error_count > 0 || h.missing_include,
                ));
            }
            count_failures_fields(
                &mut report,
                &h.file,
                h.failed.as_deref(),
                h.error_count,
                &h.errors,
                &h.error_categories,
            );
        }
        phase(&mut timings, "parse", t.elapsed());
        times.push(("파싱", t.elapsed().as_secs_f64()));
        report.cache = Some(session.stats);
        report.timings = timings;
        report.peak_rss_bytes = current_peak_rss_bytes();
        report.worker_peak_rss_bytes = worker_rss;
        report.libclang_path = libclang.path;
        report.libclang_abi = Some(libclang.abi);
        Ok(empty_built(o, report, times))
    }

    /// Builds the persistent PCHs of the units into the store beside `cache` without parsing
    /// them (`--pch-warm`, M3-D), as a build's parse would: shards of the same cache then take
    /// them. An empty atlas.
    pub(super) fn pch_warm(
        self,
        o: &Options,
        cache: &cache::Cache,
        mut timings: Vec<PhaseTiming>,
    ) -> anyhow::Result<Built> {
        let t = Instant::now();
        let units: Vec<Unit> = self.units.into_iter().map(|(_, u)| u).collect();
        // PCHs are kept beside the cache, but not of files an overlay changes (`parse_cached`)
        if self.scope.overlay.is_none() {
            let store = cache.pch_store();
            let opts = pch::BuildOpts {
                permits: &pch::Permits::new(o.jobs),
                store: Some(&store),
                worker: o.worker,
                active: None,
                warm_only: true,
            };
            pch::build_with(&units, &self.scope, &opts, &|_, _| {});
        }
        phase(&mut timings, "pch", t.elapsed());
        let report = BuildReport {
            translation_units: units.len(),
            compile_commands: self.cc.display().to_string(),
            skipped_units: self.skipped,
            skipped_unit_files: self.skipped_unit_files,
            jobs: o.jobs.max(1),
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
        phase(&mut timings, "targets", t_targets.elapsed());
        let t = Instant::now();
        let Parsed {
            gathered,
            jobs,
            cache_stats,
            worker_rss,
        } = self.parse(o, extra, (&targets, &project), &mut timings, t)?;
        times.push(("파싱", t.elapsed().as_secs_f64()));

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
        phase(&mut timings, "assemble", t.elapsed());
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
        let mut file_counts: HashMap<&str, usize> = HashMap::new();
        for (r, _) in units {
            *file_counts.entry(r.as_str()).or_default() += 1;
        }
        let multi_variant_files: HashSet<String> = file_counts
            .into_iter()
            .filter(|&(_, n)| n > 1)
            .map(|(f, _)| f.to_string())
            .collect();
        // the units only tests compile, parsed without IR (C-1)
        let skip_ir = project.ir_skip_units(targets, &unit_owners);
        // the results are gathered between the parses: "gather" is the time that took, and
        // "parse" the rest of this step. M3-D: a large build gathers runs of units on threads of
        // their own as they come, merged in order when the parses end; under `--max-rss` one run
        // does, as each holds a table of the shared headers' definitions
        let runs = if units.len() >= RUN_UNITS && self.max_rss.is_none() {
            jobs.min(4)
        } else {
            1
        };
        let mut session = extra
            .cache
            .map(|c| c.session(scope, cmake_build.as_deref()));
        if let Some(s) = session.as_mut() {
            s.collect_coverage = self.collect_coverage;
            s.cache_errors = self.cache_errors;
        }
        let coverage = self.collect_coverage.then(|| CoverageScope::of(scope));
        let parse = |take: cache::Done<'_, cache::GatheredTu>| {
            let mut order = cache::InOrder::in_runs(runs, units.len(), take);
            order.collect_coverage = self.collect_coverage;
            let out = Out::InOrder(&mut order);
            cache::parse_cached_with_plan(
                session.as_mut(),
                scope,
                &plain,
                &skip_ir,
                jobs,
                o.worker,
                None,
                self.max_rss,
                out,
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
        if let (Some(out), Some(path)) = (gathered.diagnostics.take(), extra.diagnostics_out) {
            out.finish(path)?;
        }
        let cache_stats = session.map(|s| s.stats);
        drop(plain);
        phase(timings, "parse", t.elapsed().saturating_sub(gather_time));
        phase(timings, "gather", gather_time);
        Ok(Parsed {
            gathered,
            jobs,
            cache_stats,
            worker_rss,
        })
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
    let disk = vfs::resolve_relative(
        &scope.root,
        scope.overlay.as_deref(),
        &scope.include_roots,
        rel,
    );
    source.read_from(rel, &disk)
}

fn snapshot_of(extra: &Extra) -> Option<SnapshotMeta> {
    extra.snapshot_id.as_ref().map(|id| SnapshotMeta {
        id: id.clone(),
        label: extra.snapshot_label.clone(),
        tool_version: Some(env!("CARGO_PKG_VERSION").into()),
    })
}

struct Parsed {
    gathered: Gather,
    jobs: usize,
    cache_stats: Option<cache::Stats>,
    worker_rss: Option<u64>,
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
    use super::group_shards;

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
