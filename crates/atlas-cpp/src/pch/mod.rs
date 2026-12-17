//! Reuse identical leading includes, opt-in cluster headers, and common system headers across
//! compatible units.
mod cluster;
mod prefix;
mod system;

use crate::parse::{Scope, Unit, clang_args_with_tail, driver, is_c};
use atlas_clang_ext::LoadedPpMode;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::{borrow::Cow, fs, process::Command};
use system::candidates;

pub(crate) struct GroupPch<'a> {
    pub(crate) units: Cow<'a, [Unit]>,
    dir: Option<PathBuf>,
    deps: BTreeMap<usize, Arc<[PathBuf]>>,
    external_only: BTreeSet<usize>,
    loaded_pp: BTreeMap<usize, LoadedPpMode>,
    retry_on_error: BTreeSet<usize>,
}

impl Drop for GroupPch<'_> {
    fn drop(&mut self) {
        if let Some(dir) = &self.dir {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

impl GroupPch<'_> {
    pub(crate) fn includes(&self, i: usize, paths: &mut Vec<PathBuf>) {
        if let Some(deps) = self.deps.get(&i) {
            apply_includes(self.dir.as_ref().unwrap(), deps, paths);
        }
    }
    pub(crate) fn is_external_only(&self, i: usize) -> bool {
        self.external_only.contains(&i)
    }
    /// [`Pch::loaded_pp_mode`] of the unit's PCH; everything for a unit without one.
    pub(crate) fn loaded_pp_mode(&self, i: usize) -> LoadedPpMode {
        self.loaded_pp.get(&i).copied().unwrap_or_default()
    }
    /// Whether parsing errors on unit `i` should trigger a plain non-PCH retry.
    pub(crate) fn retry_on_error(&self, i: usize) -> bool {
        self.retry_on_error.contains(&i)
    }
    fn directory(&mut self) -> Option<&Path> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        if self.dir.is_none() {
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("atlas-cpp-pch-{}-{seq}", std::process::id()));
            fs::create_dir(&dir).ok()?;
            self.dir = Some(dir);
        }
        self.dir.as_deref()
    }
}

/// A unit's included files with its PCH: none in `temp_dir`, the PCH's inputs `deps`.
pub(crate) fn apply_includes(temp_dir: &Path, deps: &[PathBuf], paths: &mut Vec<PathBuf>) {
    paths.retain(|p| !p.starts_with(temp_dir));
    paths.extend_from_slice(deps);
    // Stable sort keeps libclang's spelling when module-file-info normalizes separators.
    paths.sort();
    paths.dedup();
}

/// A built PCH: its `-resource-dir`, its path, its temporary folder, its inputs, and whether
/// every input lies strictly outside the repository scope.
pub(crate) struct Pch {
    pub(crate) resource: Option<String>,
    pub(crate) path: PathBuf,
    pub(crate) dir: PathBuf,
    pub(crate) deps: Arc<[PathBuf]>,
    pub(crate) external_only: bool,
    /// How much of the PCH's preprocessing record a unit still has to read: [`apply_includes`]
    /// adds every input of the PCH, so the inclusion directives of its system headers are only
    /// needed where one of them could reach a file the scope excludes.
    pub(crate) loaded_pp_mode: LoadedPpMode,
    /// True for opt-in cluster PCHs: if a consumer TU fails or emits errors, retry without PCH.
    pub(crate) retry_on_error: bool,
}

/// Makes a unit's `args` (compiler first) load the PCH.
pub(crate) fn use_pch(args: &mut Vec<String>, pch: &Pch) {
    args.extend(pch.resource.iter().map(|p| format!("-resource-dir={p}")));
    args.extend([
        "-include-pch".into(),
        pch.path.to_string_lossy().into_owned(),
    ]);
}

const SEARCH: [&str; 4] = ["-iquote", "-I", "-isystem", "-idirafter"];
const PERCENTAGES: [usize; 4] = [80, 75, 70, 50];

fn normalize_pch_args(args: Vec<String>) -> Option<Vec<String>> {
    let mut normalized = Vec::with_capacity(args.len());
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg.starts_with("-include") || arg.starts_with("-imacros") {
            return None;
        }
        match arg.as_str() {
            "-x" if matches!(args.next()?.as_str(), "c" | "c++") => {}
            "-xc" | "-xc++" => {}
            _ if arg.starts_with("-x") => return None,
            _ => normalized.push(arg),
        }
    }
    Some(normalized)
}

fn has_relative_path_arg(args: &[String]) -> bool {
    let flags = [
        "-F",
        "--sysroot",
        "-isysroot",
        "-B",
        "-resource-dir",
        "-ivfsoverlay",
    ];
    // linker modes spelled like `-B<path>`
    let linker_mode = |a: &&String| {
        matches!(
            a.as_str(),
            "-Bstatic" | "-Bdynamic" | "-Bsymbolic" | "-Bsymbolic-functions"
        )
    };
    args.iter()
        .enumerate()
        .filter(|(_, a)| !linker_mode(a))
        .any(|(i, a)| {
            a.starts_with('@')
                || flags.into_iter().chain(SEARCH).any(|flag| {
                    let Some(value) = a.strip_prefix(flag) else {
                        return false;
                    };
                    if value.is_empty() {
                        args.get(i + 1).is_none_or(|v| Path::new(v).is_relative())
                    } else {
                        Path::new(value.strip_prefix('=').unwrap_or(value)).is_relative()
                    }
                })
        })
}

fn is_in_scope(path: &Path, scope: &Scope) -> bool {
    [scope.normalize(path), scope.resolve_disk_path(path)]
        .iter()
        .any(|p| {
            let within = |dir: &Path| crate::paths::within(p, dir);
            within(&scope.root)
                || scope.include_roots.iter().any(|(_, d)| within(d))
                || scope.overlay.as_deref().is_some_and(within)
        })
}

fn search_dirs(args: &[String], cwd: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for flag in SEARCH {
        for (i, arg) in args.iter().enumerate() {
            if arg == flag {
                dirs.extend(args.get(i + 1).map(|p| cwd.join(p)));
            } else if let Some(p) = arg.strip_prefix(flag) {
                dirs.push(cwd.join(p));
            }
        }
    }
    dirs
}

/// `units`, those that share a PCH made to load it (`build`).
pub(crate) fn prepare<'a>(units: &'a [Unit], scope: &Scope) -> GroupPch<'a> {
    let built = Mutex::new(Vec::new());
    let mut result = build(units, scope, &|matches, pch| {
        if let Some(pch) = pch {
            built.lock().unwrap().push((matches.to_vec(), pch));
        }
    });
    for (matches, pch) in built.into_inner().unwrap() {
        for i in matches {
            use_pch(&mut result.units.to_mut()[i].args, &pch);
            result.deps.insert(i, pch.deps.clone());
            if pch.external_only {
                result.external_only.insert(i);
            }
            result.loaded_pp.insert(i, pch.loaded_pp_mode);
            if pch.retry_on_error {
                result.retry_on_error.insert(i);
            }
        }
    }
    result
}

/// Takes the indices of units and the PCH that serves them, or none.
pub(crate) type Publish<'a> = dyn Fn(&[usize], Option<Arc<Pch>>) + Sync + 'a;

/// Options controlling [`build_with`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct BuildOpts {
    pub jobs: usize,
}

/// At most so many PCH compiles at once, across every group and cluster. A permit is held only
/// while one PCH compiles, never while waiting on other builds.
struct Permits {
    free: Mutex<usize>,
    freed: Condvar,
}

impl Permits {
    fn new(jobs: usize) -> Self {
        Self {
            free: Mutex::new(jobs.max(1)),
            freed: Condvar::new(),
        }
    }

    fn acquire(&self) -> Permit<'_> {
        let free = self.free.lock().unwrap();
        let mut free = self.freed.wait_while(free, |n| *n == 0).unwrap();
        *free -= 1;
        Permit(self)
    }
}

struct Permit<'a>(&'a Permits);

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        *self.0.free.lock().unwrap() += 1;
        self.0.freed.notify_one();
    }
}

/// [`build_with`] with a PCH compile per core.
pub(crate) fn build<'a>(units: &'a [Unit], scope: &Scope, publish: &Publish) -> GroupPch<'a> {
    let jobs = std::thread::available_parallelism().map_or(1, |n| n.get());
    build_with(units, scope, &BuildOpts { jobs }, publish)
}

/// Builds PCHs for the groups of `units` with the same command and hands each unit to `publish`
/// once: first those in no group; then a group's as soon as their PCH is built, its others when it
/// has built what it can. At most `opts.jobs` PCHs compile at once. The result owns the PCHs'
/// folder.
pub(crate) fn build_with<'a>(
    units: &'a [Unit],
    scope: &Scope,
    opts: &BuildOpts,
    publish: &Publish,
) -> GroupPch<'a> {
    let mut result = GroupPch {
        units: Cow::Borrowed(units),
        dir: None,
        deps: BTreeMap::new(),
        external_only: BTreeSet::new(),
        loaded_pp: BTreeMap::new(),
        retry_on_error: BTreeSet::new(),
    };
    let atlas_ext = crate::libclang::resolved_library_path()
        .and_then(|p| atlas_clang_ext::AtlasClangExt::open(&p))
        .map(Arc::new);
    let cxx = driver("clang++");
    let cc = driver("clang");
    let compiler = |c_mode| {
        if c_mode {
            cc.as_deref()
        } else {
            cxx.as_deref()
        }
    };
    let mut groups: BTreeMap<_, Vec<usize>> = BTreeMap::new();
    for (i, u) in units.iter().enumerate() {
        let args = clang_args_with_tail(u, scope);
        let c_mode = is_c(&u.file, &args);
        if (atlas_ext.is_some() || compiler(c_mode).is_some())
            && let Some(args) = normalize_pch_args(args)
        {
            let cwd = has_relative_path_arg(&args).then_some(u.dir.as_path());
            groups.entry((c_mode, cwd, args)).or_default().push(i);
        }
    }
    let mut groups: Vec<_> = groups
        .into_iter()
        .filter(|(_, indices)| indices.len() >= 2)
        .collect();
    if !groups.is_empty() && result.directory().is_none() {
        groups.clear();
    }
    let grouped: BTreeSet<_> = groups.iter().flat_map(|g| g.1.iter().copied()).collect();
    let alone: Vec<_> = (0..units.len()).filter(|i| !grouped.contains(i)).collect();
    publish(&alone, None);
    let Some(dir) = result.dir.as_deref() else {
        return result;
    };
    let atlas_ext_ref = atlas_ext.as_deref();
    let permits = Permits::new(opts.jobs);
    let permits = &permits;
    // the groups build at once, a run of them per job
    let per = groups.len().div_ceil(opts.jobs.max(1));
    std::thread::scope(|s| {
        for run in groups.chunks(per) {
            s.spawn(move || {
                for ((c_mode, cwd, args), indices) in run {
                    let group = Group {
                        dir,
                        cwd: cwd.unwrap_or(&units[indices[0]].dir),
                        args,
                        compiler: compiler(*c_mode),
                        atlas_ext: atlas_ext_ref,
                        c_mode: *c_mode,
                        scope,
                        permits,
                    };
                    group.prepare_group(units, indices, publish);
                }
            });
        }
    });
    result
}

fn select_headers(eligible: &[(usize, BTreeSet<String>)]) -> (BTreeSet<String>, Vec<usize>) {
    let mut counts = BTreeMap::new();
    for h in eligible.iter().flat_map(|(_, headers)| headers) {
        *counts.entry(h).or_insert(0usize) += 1;
    }
    let (mut headers, mut matches) = (BTreeSet::new(), Vec::new());
    for percent in PERCENTAGES {
        let threshold = (percent * eligible.len()).div_ceil(100);
        let subset: BTreeSet<_> = counts
            .iter()
            .filter(|(_, n)| **n >= threshold)
            .map(|(&h, _)| h.clone())
            .collect();
        let matching: Vec<_> = eligible
            .iter()
            .filter_map(|(i, h)| h.is_superset(&subset).then_some(*i))
            .collect();
        if matching.len() >= 2 && subset.len() * matching.len() > headers.len() * matches.len() {
            (headers, matches) = (subset, matching);
        }
    }

    (headers, matches)
}

struct Group<'a> {
    dir: &'a Path,
    cwd: &'a Path,
    args: &'a [String],
    compiler: Option<&'a Path>,
    atlas_ext: Option<&'a atlas_clang_ext::AtlasClangExt>,
    c_mode: bool,
    scope: &'a Scope,
    permits: &'a Permits,
}

/// Takes those of `matches` still in `rest` out of it and hands them to `publish` with `pch`.
fn take(rest: &Mutex<BTreeSet<usize>>, matches: &[usize], pch: Pch, publish: &Publish) {
    let taken: Vec<usize> = {
        let mut rest = rest.lock().unwrap();
        matches.iter().copied().filter(|i| rest.remove(i)).collect()
    };
    publish(&taken, Some(Arc::new(pch)));
}

impl Group<'_> {
    /// A group's passes in order: exact leading prefix (verbatim or recursive), optional
    /// `--fast-pch` clusters built in parallel, then common system headers.
    /// Each unit goes to the first pass that takes it, and so to `publish` once.
    fn prepare_group(&self, units: &[Unit], indices: &[usize], publish: &Publish) {
        let rest = Mutex::new(indices.iter().copied().collect::<BTreeSet<_>>());
        let left = || rest.lock().unwrap().iter().copied().collect::<Vec<_>>();
        let dirs = search_dirs(self.args, self.cwd);
        if let Some(found) = prefix::select_leading_prefix(units, indices, &dirs, self.scope)
            && let Some(pch) = self.build_pass(indices[0], "p", found.text, true, false)
        {
            let valid = prefix::filter_safe_wrappers(
                &found.matches,
                &found.wrappers,
                &pch.deps,
                self.scope,
            );
            if valid.len() >= 2 {
                take(&rest, &valid, pch, publish);
            }
        }
        let cluster_ok = self.scope.fast_pch
            && (self.scope.no_ir || self.atlas_ext.is_none_or(|e| e.supports_pch_ir_fix()));
        if cluster_ok {
            let plans = cluster::select_clusters(units, &left(), &dirs, self.args, self.scope);
            self.build_clusters_parallel(indices[0], &plans, &rest, publish);
        }
        let mut seen = HashMap::new();
        let mut eligible: Vec<_> = left()
            .into_iter()
            .filter_map(|i| Some((i, candidates(&units[i].file, &dirs, &mut seen, self.scope)?)))
            .collect();
        for pass in 0..2 {
            let (headers, matches) = select_headers(&eligible);
            if matches.is_empty() {
                break;
            }

            let text = headers
                .into_iter()
                .map(|h| format!("#include <{h}>\n"))
                .collect();
            let Some(pch) = self.build_pass(indices[0], &pass.to_string(), text, false, false)
            else {
                break;
            };
            eligible.retain(|(i, _)| matches.binary_search(i).is_err());
            take(&rest, &matches, pch, publish);
        }
        publish(&left(), None);
    }

    /// Builds the cluster PCHs at once (as permits allow); each takes its units when built.
    fn build_clusters_parallel(
        &self,
        first: usize,
        plans: &[cluster::ClusterPlan],
        rest: &Mutex<BTreeSet<usize>>,
        publish: &Publish,
    ) {
        std::thread::scope(|s| {
            for (idx, plan) in plans.iter().enumerate() {
                s.spawn(move || {
                    let text = plan.text.clone();
                    if let Some(pch) = self.build_pass(first, &format!("c{idx}"), text, true, true)
                    {
                        take(rest, &plan.matches, pch, publish);
                    }
                });
            }
        });
    }

    fn build_pass(
        &self,
        first: usize,
        pass: &str,
        text: String,
        allow_project: bool,
        retry_on_error: bool,
    ) -> Option<Pch> {
        let _permit = self.permits.acquire();
        let (ext, lang) = if self.c_mode {
            ("h", "c-header")
        } else {
            ("hpp", "c++-header")
        };
        let hpp = self.dir.join(format!("group_{first}_{pass}.{ext}"));
        let pch = hpp.with_extension("pch");

        fs::write(&hpp, text).ok()?;
        // the templates the headers use are instantiated once, in the PCH, where the compiler can
        const INSTANTIATE: &str = "-fpch-instantiate-templates";
        if let Some(atlas) = self.atlas_ext {
            return self.build_pass_in_process(
                atlas,
                lang,
                &hpp,
                &pch,
                allow_project,
                retry_on_error,
                INSTANTIATE,
            );
        }
        let compiler = self.compiler?;
        let compile = |instantiate: bool| {
            Command::new(compiler)
                .current_dir(self.cwd)
                .args(self.args)
                .args(instantiate.then_some(INSTANTIATE))
                .args(["-MMD", "-MP", "-MF"])
                .arg(hpp.with_extension("d"))
                .args(["-Xclang", "-detailed-preprocessing-record"])
                .args(["-x", lang])
                .arg(&hpp)
                .args(["-Wno-error", "-o"])
                .arg(&pch)
                .output()
        };
        let compiled = match compile(!self.c_mode) {
            // a compiler without the flag names it in its error
            Ok(out)
                if !self.c_mode
                    && !out.status.success()
                    && String::from_utf8_lossy(&out.stderr).contains(INSTANTIATE) =>
            {
                compile(false)
            }
            other => other,
        };
        // -MP exposes project headers. The PCH input table includes nested system headers
        // skipped by libclang's per-TU inclusion walk.
        if compiled.is_ok_and(|out| out.status.success())
            && (allow_project
                || fs::read_to_string(hpp.with_extension("d"))
                    .is_ok_and(|d| !d.lines().any(|l| l.ends_with(':'))))
            && let Ok(info) = Command::new(compiler)
                .arg("-module-file-info")
                .arg(&pch)
                .output()
            && info.status.success()
        {
            let info = String::from_utf8_lossy(&info.stdout);
            let fields = info.lines().map(str::trim_start);
            let resource = fields
                .clone()
                .find(|l| l.starts_with("Resource dir"))
                .and_then(|l| l.split('\'').nth(1))
                .map(str::to_owned);
            let inputs = fields.filter_map(|l| l.strip_prefix("Input file: "));
            let deps: Arc<[PathBuf]> = inputs
                .map(|p| PathBuf::from(p.strip_suffix(" [System]").unwrap_or(p)))
                .filter(|p| !p.starts_with(self.dir))
                .collect();
            self.finish_pch(pch, resource, deps, allow_project, retry_on_error)
        } else {
            None
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_pass_in_process(
        &self,
        atlas: &atlas_clang_ext::AtlasClangExt,
        lang: &str,
        hpp: &Path,
        pch: &Path,
        allow_project: bool,
        retry_on_error: bool,
        instantiate: &str,
    ) -> Option<Pch> {
        let mut args = Vec::with_capacity(self.args.len() + 10);
        args.push(if self.c_mode { "clang" } else { "clang++" }.to_owned());
        args.extend(self.args.iter().cloned());
        if !self.c_mode {
            args.push(instantiate.to_owned());
        }
        args.extend([
            "-Xclang".into(),
            "-detailed-preprocessing-record".into(),
            "-x".into(),
            lang.into(),
            hpp.to_string_lossy().into_owned(),
            "-Wno-error".into(),
            "-o".into(),
            pch.to_string_lossy().into_owned(),
        ]);
        let built = atlas
            .build_pch(&args, self.cwd, allow_project, self.dir)
            .ok()?;
        self.finish_pch(
            pch.to_path_buf(),
            built.resource,
            built.deps.into(),
            allow_project,
            retry_on_error,
        )
    }

    fn finish_pch(
        &self,
        path: PathBuf,
        resource: Option<String>,
        deps: Arc<[PathBuf]>,
        allow_project: bool,
        retry_on_error: bool,
    ) -> Option<Pch> {
        if c_system_pch_triggers_msvc_intrin_tax(
            self.c_mode,
            allow_project,
            self.args,
            self.scope,
            resource.as_deref(),
            &deps,
        ) {
            return None;
        }
        let any_in_scope = deps.iter().any(|p| is_in_scope(p, self.scope));
        let has_excluded_dep = any_in_scope
            && deps.iter().any(|p| {
                crate::paths::relative_to(&self.scope.root, p)
                    .is_some_and(|rel| self.scope.excluded(&rel))
            });
        let loaded_pp_mode = if !any_in_scope {
            LoadedPpMode::SkipAll
        } else if !has_excluded_dep {
            LoadedPpMode::SkipSystem
        } else {
            LoadedPpMode::Full
        };
        Some(Pch {
            resource,
            path,
            dir: self.dir.to_owned(),
            // Only C PCHs use excludeDeclarationsFromPCH: in C++, libclang switches to
            // ASTUnit::TopLevelDecls, which surfaces implicit template instantiations.
            external_only: self.c_mode && !any_in_scope,
            loaded_pp_mode,
            retry_on_error,
            deps,
        })
    }
}

fn c_system_pch_triggers_msvc_intrin_tax(
    c_mode: bool,
    allow_project: bool,
    args: &[String],
    scope: &Scope,
    resource: Option<&str>,
    deps: &[PathBuf],
) -> bool {
    cfg!(windows)
        && c_mode
        && !allow_project
        && scope.clang_resource_dir.is_none()
        && !args
            .iter()
            .any(|a| a == "-resource-dir" || a.starts_with("-resource-dir="))
        && resource.is_some()
        && !deps.iter().any(|p| {
            p.file_name().is_some_and(|n| {
                n.eq_ignore_ascii_case("intrin.h") || n.eq_ignore_ascii_case("windows.h")
            })
        })
}

#[cfg(test)]
mod tests;
