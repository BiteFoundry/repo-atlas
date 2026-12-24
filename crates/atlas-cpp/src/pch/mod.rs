//! Reuse identical leading includes, opt-in cluster headers, and common system headers across
//! compatible units.
mod cluster;
mod prefix;
mod store;
mod system;

use crate::parse::{ParseOpts, Scope, Unit, clang_args_with_tail, driver, is_c};
use crate::worker::millis;
use crate::{PchGroupStat, PchStats};
use atlas_clang_ext::LoadedPpMode;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;
use std::{borrow::Cow, fs, process::Command};
use store::HitOutcome;
pub(crate) use store::Store;
use system::candidates;

pub(crate) struct GroupPch<'a> {
    pub(crate) units: Cow<'a, [Unit]>,
    dir: Option<PathBuf>,
    pchs: BTreeMap<usize, Arc<Pch>>,
    log: Mutex<Log>,
}

/// The units a PCH was given to, parsed with it, parsed with one built on it, and parsed again
/// without it as they failed or had an error.
#[derive(Default)]
pub(crate) struct PchUse {
    served: AtomicUsize,
    consumed: AtomicUsize,
    chained: AtomicUsize,
    retries_failed: AtomicUsize,
    retries_speculative: AtomicUsize,
    parent: Option<Arc<PchUse>>,
}

/// How a pass got its PCH, or why it has none.
enum Outcome {
    Hit,
    Compiled,
    /// not compiled for fewer than two active units
    LowActive,
    /// the reason's name in [`PchStats::fallback_reasons`], and what the compiler said
    Failed(&'static str, String),
}

fn compile_failed(why: impl std::fmt::Display) -> Outcome {
    Outcome::Failed("compile_failed", why.to_string())
}

/// One pass of a group: a PCH planned for `units` units, `needed` of them active.
struct Pass {
    id: String,
    kind: &'static str,
    units: usize,
    needed: usize,
    wall_ms: u64,
    bytes: u64,
    outcome: Outcome,
    uses: Arc<PchUse>,
}

/// What [`build_with`] did, for [`GroupPch::stats`].
#[derive(Default)]
struct Log {
    /// the groups of units of one command: all, those with an active unit, those of one unit
    groups: [usize; 3],
    /// per deterministic command-group ID: `(unit indices in the passed `units` slice, any_active)`
    group_members: BTreeMap<String, (Vec<usize>, bool)>,
    passes: Vec<Pass>,
    /// the groups that had a pass end, by their first unit
    passed: BTreeSet<usize>,
    invalid: BTreeMap<&'static str, usize>,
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
        if let Some(pch) = self.pch(i) {
            apply_includes(&pch.dir, &pch.deps, paths);
        }
    }
    /// Unit `i`'s PCH, if it has one.
    pub(crate) fn pch(&self, i: usize) -> Option<&Pch> {
        self.pchs.get(&i).map(|p| &**p)
    }
    #[cfg(test)]
    pub(crate) fn is_external_only(&self, i: usize) -> bool {
        self.pch(i).is_some_and(|p| p.external_only)
    }
    /// [`Pch::loaded_pp_mode`] of the unit's PCH; everything for a unit without one.
    #[cfg(test)]
    pub(crate) fn loaded_pp_mode(&self, i: usize) -> LoadedPpMode {
        parse_opts(self.pch(i), false).loaded_pp
    }
    /// Per command-group ID: `(unit indices in the slice passed to build_with, any_active)`.
    pub(crate) fn group_members(&self) -> BTreeMap<String, (Vec<usize>, bool)> {
        self.log.lock().unwrap().group_members.clone()
    }

    /// What the PCHs did for the `parsed` units of a parse that has ended; for none
    /// (`--pch-warm`), what they are there for.
    pub(crate) fn stats(&self, parsed: Option<usize>) -> PchStats {
        let log = self.log.lock().unwrap();
        let mut s = PchStats {
            groups_total: log.groups[0],
            groups_active: log.groups[1],
            groups_singleton: log.groups[2],
            manifests_invalidated: log.invalid.values().sum(),
            ..PchStats::default()
        };
        let mut why: BTreeMap<&str, usize> = log.invalid.clone();
        for p in &log.passes {
            let of = |n: &AtomicUsize| n.load(Ordering::Relaxed);
            let kind = match p.kind {
                "prefix" => &mut s.prefix,
                "cluster" => &mut s.cluster,
                "chained_cluster" => &mut s.chained_cluster,
                _ => &mut s.system,
            };
            let (status, reason) = match &p.outcome {
                Outcome::Hit => {
                    kind.store_hits += 1;
                    ("store_hit", None)
                }
                Outcome::Compiled => {
                    kind.compiled += 1;
                    ("compiled", None)
                }
                Outcome::LowActive => {
                    kind.skipped_low_active += 1;
                    *why.entry("low_active").or_default() += 1;
                    continue;
                }
                Outcome::Failed(name, said) => {
                    kind.compile_failed += 1;
                    *why.entry(name).or_default() += 1;
                    ("failed", Some(said.clone()))
                }
            };
            kind.compile_wall_ms += p.wall_ms;
            kind.total_bytes += p.bytes;
            let consumed_tus = of(&p.uses.consumed) + of(&p.uses.chained);
            let (failed, speculative) =
                (of(&p.uses.retries_failed), of(&p.uses.retries_speculative));
            let retries = failed + speculative;
            s.retries_failed += failed;
            s.retries_speculative += speculative;
            if reason.is_some() {
                s.groups_failed += 1;
            } else {
                s.groups_succeeded += 1;
                let unused = parsed.is_some() && p.needed > 0 && consumed_tus == 0;
                s.groups_unused += usize::from(unused);
            }
            s.units_with_pch += match parsed {
                Some(_) => of(&p.uses.consumed),
                None => of(&p.uses.served),
            };
            s.groups.push(PchGroupStat {
                group_id: p.id.clone(),
                kind: p.kind.into(),
                unit_count: p.units,
                consumed_tus,
                build_wall_ms: p.wall_ms,
                pch_bytes: p.bytes,
                status: status.into(),
                fallback_reason: reason,
                inefficient: parsed.is_some()
                    && p.wall_ms > 0
                    && (consumed_tus <= 1 || retries > consumed_tus),
            });
        }
        for (name, n) in [
            ("consumer_failed", s.retries_failed),
            ("consumer_errors", s.retries_speculative),
        ] {
            if n > 0 {
                why.insert(name, n);
            }
        }
        s.groups.sort_by(|a, b| a.group_id.cmp(&b.group_id));
        s.fallback_reasons = why.into_iter().map(|(k, n)| (k.into(), n)).collect();
        let units = parsed.unwrap_or(self.units.len());
        s.units_without_pch = units.saturating_sub(s.units_with_pch);
        s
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

/// A unit's included files with its PCH: none in `temp_dir` (where the PCH's main file is), the
/// PCH's inputs `deps`.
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
    /// True for opt-in cluster PCHs and stored ones: if a consumer TU fails or emits errors, retry
    /// without PCH.
    pub(crate) retry_on_error: bool,
    /// An input of the PCH is a file the scope excludes, which the unit's own walk does not see:
    /// the unit wants IR as it would reading that file itself ([`crate::parse::Tu`]).
    pub(crate) has_excluded: bool,
    /// The PCH's content in the [`Store`]: its inputs' digests, the PCH it builds on, its
    /// command and the program; none when it is not stored.
    pub(crate) generation_id: Option<[u8; 32]>,
    pub(crate) parent_generation_id: Option<[u8; 32]>,
    /// The store's manifest that names the PCH.
    pub(crate) manifest: Option<PathBuf>,
    pub(crate) uses: Arc<PchUse>,
}

/// How a unit parses with `pch`: speculatively where the PCH asks; without IR with `skip_ir`.
pub(crate) fn parse_opts(pch: Option<&Pch>, skip_ir: bool) -> ParseOpts {
    ParseOpts {
        exclude_pch: pch.is_some_and(|p| p.external_only),
        loaded_pp: pch.map_or_else(Default::default, |p| p.loaded_pp_mode),
        speculative: pch.is_some_and(|p| p.retry_on_error),
        skip_ir,
        pch_has_excluded: pch.is_some_and(|p| p.has_excluded),
    }
}

/// Whether a parse with `pch` is dropped for one without it: one that failed, as when the PCH
/// does not load, or one with errors where the PCH asks ([`Pch::retry_on_error`]).
pub(crate) fn retry(pch: Option<&Pch>, failed: bool, errors: usize) -> bool {
    pch.is_some_and(|p| failed || (p.retry_on_error && errors > 0))
}

/// Counts a unit whose parse with `pch` is the one kept.
pub(crate) fn consumed(pch: Option<&Pch>) {
    if let Some(pch) = pch {
        pch.uses.consumed.fetch_add(1, Ordering::Relaxed);
        if let Some(parent) = &pch.uses.parent {
            parent.chained.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// After a parse with `pch` was dropped for one without, which is counted: when it `failed` and
/// that one did not, the PCH does not load, and the store forgets it so that the next build makes
/// it again. The PCH itself stays for whoever reads it now.
pub(crate) fn retried(pch: Option<&Pch>, failed: bool, failed_without: bool) {
    if let Some(pch) = pch {
        let retries = match failed {
            true => &pch.uses.retries_failed,
            false => &pch.uses.retries_speculative,
        };
        retries.fetch_add(1, Ordering::Relaxed);
    }
    let manifest = pch.and_then(|p| p.manifest.as_ref());
    if let Some(manifest) = manifest.filter(|_| failed && !failed_without) {
        let _ = fs::remove_file(manifest);
    }
}

/// Makes a unit's `args` (compiler first) load the PCH.
pub(crate) fn use_pch(args: &mut Vec<String>, pch: &Pch) {
    args.extend(pch.resource.iter().map(|p| format!("-resource-dir={p}")));
    args.extend([
        "-include-pch".into(),
        pch.path.to_string_lossy().into_owned(),
    ]);
}

/// The options that name search folders, in the order clang reads the folders.
const SEARCH: [&str; 5] = ["-iquote", "-I", "-isystem", "-isystem-after", "-idirafter"];
const PERCENTAGES: [usize; 4] = [80, 75, 70, 50];

fn normalize_pch_args(args: Vec<String>) -> Option<Vec<String>> {
    let mut normalized = Vec::with_capacity(args.len());
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        // forced includes go into the PCH as they come; a unit with a PCH of its own gets none
        if arg.starts_with("-include-pch") {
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
        "-include",
        "-imacros",
    ];
    // linker modes spelled like `-B<path>`
    let linker_mode = |a: &&String| {
        matches!(
            a.as_str(),
            "-Bstatic" | "-Bdynamic" | "-Bsymbolic" | "-Bsymbolic-functions"
        )
    };
    crate::parse::has_relative_forced_include(args)
        || args
            .iter()
            .enumerate()
            .filter(|(_, a)| !linker_mode(a))
            .any(|(i, a)| {
                a.starts_with('@')
                    || flags.into_iter().chain(SEARCH).any(|flag| {
                        let Some(value) = option_value(a, flag) else {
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

/// Absolutizes relative entries in a path-list environment variable against `base`, matching
/// libclang's resolution against the process working directory.
pub(crate) fn absolutize_env_list(value: &str, base: &Path) -> String {
    if value.is_empty() {
        return String::new();
    }
    let dirs: Vec<PathBuf> = std::env::split_paths(value)
        .map(|d| if d.is_absolute() { d } else { base.join(d) })
        .collect();
    std::env::join_paths(dirs)
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|_| value.to_owned())
}

/// The header search environment clang reads besides its arguments: the `*_INCLUDE_PATH`
/// variables; on Windows `INCLUDE`, `EXTERNAL_INCLUDE` and the `/external:env:` ones; on macOS
/// `SDKROOT` without `-isysroot`. Those set, in that order.
pub(crate) fn search_env(args: &[String]) -> Vec<(String, String)> {
    let cwd = std::env::current_dir().ok();
    let get = |name: &str| {
        let val = std::env::var(name).ok()?;
        Some(match &cwd {
            Some(base) if name != "SDKROOT" => absolutize_env_list(&val, base),
            _ => val,
        })
    };
    search_env_with(args, cfg!(windows), cfg!(target_os = "macos"), get)
}

fn search_env_with(
    args: &[String],
    windows: bool,
    macos: bool,
    get: impl Fn(&str) -> Option<String>,
) -> Vec<(String, String)> {
    let mut names: Vec<&str> = vec![
        "CPATH",
        "C_INCLUDE_PATH",
        "CPLUS_INCLUDE_PATH",
        "OBJC_INCLUDE_PATH",
        "OBJCPLUS_INCLUDE_PATH",
    ];
    if windows {
        names.extend(["INCLUDE", "EXTERNAL_INCLUDE"]);
        names.extend(args.iter().filter_map(|a| a.strip_prefix("/external:env:")));
    }
    if macos && !args.iter().any(|a| a.starts_with("-isysroot")) {
        names.push("SDKROOT");
    }
    let set = names.into_iter().map(|n| Some((n.to_owned(), get(n)?)));
    set.flatten().collect()
}

/// What `arg` gives the option `flag`: empty when its value is the next argument.
fn option_value<'a>(arg: &'a str, flag: &str) -> Option<&'a str> {
    let value = arg.strip_prefix(flag)?;
    (flag != "-isystem" || !value.starts_with("-after")).then_some(value)
}

/// The folders a command and its environment name for `#include`, in the order clang searches them,
/// before its own.
#[derive(Hash)]
pub(crate) struct SearchDirs {
    all: Vec<PathBuf>,
    /// how many come first for `"x.h"` alone (`-iquote`)
    quote: usize,
    /// where the `-I` and `CPATH` folders after those end
    user: usize,
    /// where `-isystem-after`/`-idirafter` begin (host default system dirs sit here)
    after: usize,
}

pub(crate) fn search_dirs(args: &[String], cwd: &Path, c_mode: bool) -> SearchDirs {
    let env_cwd = std::env::current_dir().unwrap_or_else(|_| cwd.to_path_buf());
    search_dirs_in(args, cwd, &env_cwd, c_mode, |name| std::env::var(name).ok())
}

#[cfg(test)]
fn search_dirs_with(
    args: &[String],
    cwd: &Path,
    c_mode: bool,
    get: impl Fn(&str) -> Option<String>,
) -> SearchDirs {
    search_dirs_in(args, cwd, cwd, c_mode, get)
}

fn search_dirs_in(
    args: &[String],
    cwd: &Path,
    env_cwd: &Path,
    c_mode: bool,
    get: impl Fn(&str) -> Option<String>,
) -> SearchDirs {
    const DIRECT_SKIP: [&str; 12] = [
        "-D",
        "-U",
        "-x",
        "-target",
        "-arch",
        "-include",
        "-imacros",
        "-include-pch",
        "-fmodule-map-file",
        "-mllvm",
        "-Xassembler",
        "-Xlinker",
    ];
    const FWD_SKIP: [&str; 8] = [
        "-D",
        "-U",
        "-x",
        "-target",
        "-include",
        "-imacros",
        "-include-pch",
        "-fmodule-map-file",
    ];
    const FWD_SEARCH: [&str; 9] = [
        "-iquote",
        "-I",
        "-isystem-after",
        "-isystem",
        "-idirafter",
        "-internal-isystem",
        "-internal-externc-isystem",
        "-c-isystem",
        "-cxx-isystem",
    ];
    let mut iquote = Vec::new();
    let mut iquote_pp = Vec::new();
    let mut iquote_fe = Vec::new();
    let mut inc = Vec::new();
    let mut inc_pp = Vec::new();
    let mut inc_fe = Vec::new();
    let mut isys = Vec::new();
    let mut isys_pp = Vec::new();
    let mut isys_fe = Vec::new();
    let mut lang_fwd = Vec::new();
    let mut internal_isys = Vec::new();
    let mut sysafter = Vec::new();
    let mut sysafter_pp = Vec::new();
    let mut sysafter_fe = Vec::new();
    let mut after = Vec::new();
    let mut after_pp = Vec::new();
    let mut after_fe = Vec::new();
    let mut resource_dir: Option<PathBuf> = None;
    let mut sysroot: Option<PathBuf> = None;
    let mut isysroot: Option<PathBuf> = None;
    let mut target_triple: Option<String> = None;
    let mut no_std_inc = false;
    let mut no_builtin_inc = false;

    enum Pending {
        None,
        Flag(&'static str),
        Skip,
    }
    #[allow(clippy::too_many_arguments)]
    let push_fwd = |flag: &str,
                    raw: &str,
                    is_fe: bool,
                    iquote_pp: &mut Vec<PathBuf>,
                    iquote_fe: &mut Vec<PathBuf>,
                    inc_pp: &mut Vec<PathBuf>,
                    inc_fe: &mut Vec<PathBuf>,
                    isys_pp: &mut Vec<PathBuf>,
                    isys_fe: &mut Vec<PathBuf>,
                    lang_fwd: &mut Vec<PathBuf>,
                    internal_isys: &mut Vec<PathBuf>,
                    sysafter_pp: &mut Vec<PathBuf>,
                    sysafter_fe: &mut Vec<PathBuf>,
                    after_pp: &mut Vec<PathBuf>,
                    after_fe: &mut Vec<PathBuf>| {
        if raw.is_empty() || raw == "-" || raw.starts_with('=') {
            return;
        }
        let p = cwd.join(raw);
        match flag {
            "-iquote" if is_fe => iquote_fe.push(p),
            "-iquote" => iquote_pp.push(p),
            "-I" if is_fe => inc_fe.push(p),
            "-I" => inc_pp.push(p),
            "-isystem" if is_fe => isys_fe.push(p),
            "-isystem" => isys_pp.push(p),
            "-c-isystem" if c_mode => lang_fwd.push(p),
            "-cxx-isystem" if !c_mode => lang_fwd.push(p),
            "-internal-isystem" | "-internal-externc-isystem" => internal_isys.push(p),
            "-isystem-after" if is_fe => sysafter_fe.push(p),
            "-isystem-after" => sysafter_pp.push(p),
            "-idirafter" if is_fe => after_fe.push(p),
            "-idirafter" => after_pp.push(p),
            _ => {}
        }
    };
    // A29: driver-generated `-resource-dir` and `--sysroot` directories are NOT suppressed by
    // forwarded `-Xclang -nobuiltininc` / `-nostdsysteminc`; only driver flags disable them.
    let mut observe_fwd = |word: &str, is_fe: bool, state: &mut Pending| {
        match std::mem::replace(state, Pending::None) {
            Pending::Flag(flag) => {
                push_fwd(
                    flag,
                    word,
                    is_fe,
                    &mut iquote_pp,
                    &mut iquote_fe,
                    &mut inc_pp,
                    &mut inc_fe,
                    &mut isys_pp,
                    &mut isys_fe,
                    &mut lang_fwd,
                    &mut internal_isys,
                    &mut sysafter_pp,
                    &mut sysafter_fe,
                    &mut after_pp,
                    &mut after_fe,
                );
                return;
            }
            Pending::Skip => return,
            Pending::None => {}
        }
        if let Some(&flag) = FWD_SEARCH.iter().find(|&&f| f == word) {
            *state = Pending::Flag(flag);
            return;
        }
        if FWD_SKIP.contains(&word) {
            *state = Pending::Skip;
            return;
        }
        for &flag in &FWD_SEARCH {
            if let Some(rest) = option_value(word, flag)
                && !rest.is_empty()
            {
                push_fwd(
                    flag,
                    rest,
                    is_fe,
                    &mut iquote_pp,
                    &mut iquote_fe,
                    &mut inc_pp,
                    &mut inc_fe,
                    &mut isys_pp,
                    &mut isys_fe,
                    &mut lang_fwd,
                    &mut internal_isys,
                    &mut sysafter_pp,
                    &mut sysafter_fe,
                    &mut after_pp,
                    &mut after_fe,
                );
                break;
            }
        }
    };
    let (mut fe, mut pp) = (Pending::None, Pending::None);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let f = arg.as_str();
        match f {
            "-Xclang" => {
                if let Some(w) = it.next() {
                    observe_fwd(w, true, &mut fe);
                }
            }
            "-Xpreprocessor" => {
                if let Some(w) = it.next() {
                    observe_fwd(w, false, &mut pp);
                }
            }
            _ if f.starts_with("-Wp,") => {
                for w in f["-Wp,".len()..].split(',') {
                    observe_fwd(w, false, &mut pp);
                }
            }
            "-nostdinc" => {
                no_std_inc = true;
                no_builtin_inc = true;
            }
            "-nostdlibinc" => no_std_inc = true,
            "-nobuiltininc" => no_builtin_inc = true,
            "-target" => {
                if let Some(t) = it.next()
                    && !t.is_empty()
                {
                    target_triple = Some(t.to_ascii_lowercase());
                }
            }
            "-resource-dir" => {
                if let Some(d) = it.next()
                    && !d.is_empty()
                {
                    resource_dir = Some(cwd.join(d));
                }
            }
            "--sysroot" => {
                if let Some(d) = it.next()
                    && !d.is_empty()
                {
                    sysroot = Some(cwd.join(d));
                }
            }
            "-isysroot" => {
                if let Some(d) = it.next()
                    && !d.is_empty()
                {
                    isysroot = Some(cwd.join(d));
                }
            }
            _ if DIRECT_SKIP.contains(&f) => {
                let _ = it.next();
            }
            _ => {
                if let Some(t) = f.strip_prefix("--target=").filter(|t| !t.is_empty()) {
                    target_triple = Some(t.to_ascii_lowercase());
                } else if let Some(d) = f.strip_prefix("-resource-dir=").filter(|d| !d.is_empty()) {
                    resource_dir = Some(cwd.join(d));
                } else if let Some(d) = f.strip_prefix("--sysroot=").filter(|d| !d.is_empty()) {
                    sysroot = Some(cwd.join(d));
                } else if let Some(d) = f.strip_prefix("-isysroot").filter(|d| !d.is_empty()) {
                    isysroot = Some(cwd.join(d));
                } else {
                    for flag in SEARCH {
                        if let Some(val) = option_value(f, flag) {
                            let dir = if val.is_empty() {
                                it.next().map(String::as_str)
                            } else {
                                Some(val)
                            };
                            if let Some(d) = dir {
                                let p = cwd.join(d);
                                match flag {
                                    "-iquote" => iquote.push(p),
                                    "-I" => inc.push(p),
                                    "-isystem" => isys.push(p),
                                    "-isystem-after" => sysafter.push(p),
                                    "-idirafter" => after.push(p),
                                    _ => {}
                                }
                            }
                            break;
                        }
                    }
                }
            }
        }
    }
    let mut system_before_after = Vec::new();
    system_before_after.extend(isys);
    system_before_after.extend(isys_pp);
    system_before_after.extend(isys_fe);
    let lang_env = if c_mode {
        get("C_INCLUDE_PATH")
    } else {
        get("CPLUS_INCLUDE_PATH")
    };
    if let Some(list) = lang_env.filter(|l| !l.is_empty()) {
        system_before_after.extend(std::env::split_paths(&list).map(|d| env_cwd.join(d)));
    }
    system_before_after.extend(lang_fwd);
    if !no_builtin_inc && let Some(res) = resource_dir {
        system_before_after.push(res.join("include"));
    }
    system_before_after.extend(internal_isys);
    // A34: Linux uses `--sysroot` (while Darwin/macOS uses `-isysroot`), and multiarch subdirs
    // follow the effective target triple (or host Linux arch) even before the dir exists on disk.
    let darwin_target = target_triple
        .as_deref()
        .map_or(cfg!(target_os = "macos"), |t| {
            t.split('-')
                .any(|p| p.starts_with("darwin") || p == "macos")
        });
    let linux_multiarch: Option<&str> = match target_triple.as_deref() {
        Some(t) if t.split('-').any(|p| p == "linux") => {
            let arch = t.split('-').next().unwrap_or_default();
            match arch {
                "aarch64" | "arm64" => Some("aarch64-linux-gnu"),
                "x86_64" | "amd64" => Some("x86_64-linux-gnu"),
                "arm" | "armv7" | "armv7l" => Some("arm-linux-gnueabihf"),
                "riscv64" => Some("riscv64-linux-gnu"),
                "i386" | "i686" => Some("i386-linux-gnu"),
                _ => None,
            }
        }
        Some(_) => None,
        None if cfg!(target_os = "linux") => match std::env::consts::ARCH {
            "aarch64" => Some("aarch64-linux-gnu"),
            "x86_64" => Some("x86_64-linux-gnu"),
            "arm" => Some("arm-linux-gnueabihf"),
            "riscv64" => Some("riscv64-linux-gnu"),
            "x86" => Some("i386-linux-gnu"),
            _ => None,
        },
        None => None,
    };
    let active_sysroot = if darwin_target {
        isysroot.or(sysroot)
    } else {
        sysroot.or(isysroot)
    };
    if !no_std_inc && let Some(sr) = active_sysroot {
        system_before_after.push(sr.join("usr").join("local").join("include"));
        let usr_inc = sr.join("usr").join("include");
        if let Some(ma) = linux_multiarch {
            system_before_after.push(usr_inc.join(ma));
        }
        system_before_after.push(usr_inc);
    }
    let mut after_all = Vec::new();
    after_all.extend(sysafter);
    after_all.extend(sysafter_pp);
    after_all.extend(sysafter_fe);
    after_all.extend(after);
    after_all.extend(after_pp);
    after_all.extend(after_fe);
    // Match Clang's `InitHeaderSearch::RemoveDuplicates`: angled dirs duplicated in a system tier
    // are removed from the angled tier so shadow ordering matches Clang's effective precedence.
    let system_keys: std::collections::HashSet<PathBuf> = system_before_after
        .iter()
        .chain(&after_all)
        .map(|d| crate::paths::normalize_path(d, false))
        .collect();
    let mut all = Vec::new();
    all.extend(iquote);
    all.extend(iquote_pp);
    all.extend(iquote_fe);
    let quote = all.len();
    let mut angled = Vec::new();
    angled.extend(inc);
    angled.extend(inc_pp);
    if let Some(list) = get("CPATH").filter(|l| !l.is_empty()) {
        angled.extend(std::env::split_paths(&list).map(|d| env_cwd.join(d)));
    }
    angled.extend(inc_fe);
    for d in angled {
        if !system_keys.contains(&crate::paths::normalize_path(&d, false)) {
            all.push(d);
        }
    }
    let user = all.len();
    all.extend(system_before_after);
    let after_idx = all.len();
    all.extend(after_all);
    SearchDirs {
        all,
        quote,
        user,
        after: after_idx,
    }
}

/// Whether `CPATH` or the language's `C*_INCLUDE_PATH` contains any relative directory entry.
fn has_relative_env_path(c_mode: bool) -> bool {
    let lang_var = if c_mode {
        "C_INCLUDE_PATH"
    } else {
        "CPLUS_INCLUDE_PATH"
    };
    ["CPATH", lang_var].into_iter().any(|name| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .is_some_and(|list| std::env::split_paths(&list).any(|d| d.is_relative()))
    })
}

/// Result of scanning one file for shadowing header paths.
pub(crate) struct FileShadows {
    pub(crate) paths: Vec<PathBuf>,
    /// True when the file contains a non-literal `#include` (e.g. `#include F`).
    pub(crate) has_computed_include: bool,
}

fn is_computed_include(line: &str) -> bool {
    let Some(rest) = prefix::directive(line).and_then(|d| d.strip_prefix("include")) else {
        return false;
    };
    let rest = match rest.as_bytes().first() {
        Some(b' ' | b'\t') => rest.trim_ascii_start(),
        _ => return false,
    };
    !rest.is_empty() && !rest.starts_with(['"', '<'])
}

impl SearchDirs {
    pub(crate) fn all(&self) -> &[PathBuf] {
        &self.all
    }

    /// The folders an include spelled `lit` searches from a file in no project folder (a PCH's).
    fn of(&self, lit: &str) -> &[PathBuf] {
        let quoted = lit.starts_with('"');
        &self.all[if quoted { 0 } else { self.quote }..]
    }

    /// Where clang looks for `lit`, in order: `"x.h"` in the folder of `from` first.
    fn places<'a>(
        &'a self,
        from: Option<&'a Path>,
        lit: &'a str,
    ) -> impl Iterator<Item = PathBuf> + 'a {
        let own = from.filter(|_| lit.starts_with('"')).and_then(Path::parent);
        (own.into_iter())
            .chain(self.of(lit).iter().map(PathBuf::as_path))
            .map(|d| d.join(&lit[1..lit.len() - 1]))
    }

    /// Where a new file would be read instead of `file` or instead of one it includes: the places
    /// searched before the one that has it, none of which has a file now.
    pub(crate) fn shadows_scan(&self, file: &Path, scope: &Scope) -> FileShadows {
        let text = fs::read(scope.resolve_disk_path(file)).unwrap_or_default();
        let mut out = Vec::new();
        let mut has_computed_include = false;
        for line in cluster::directive_lines(&String::from_utf8_lossy(&text)) {
            if let Some((_, lit)) = prefix::include_literal(&line) {
                out.extend((self.places(Some(file), &lit)).take_while(|p| !scope.exists(p)));
            } else if is_computed_include(&line) {
                has_computed_include = true;
            }
        }
        // a computed `#include` does not say in the text what it named
        for (i, dir) in self.all.iter().enumerate() {
            if let Some(rel) = crate::paths::relative_to(dir, file) {
                let before = self.all[..i].iter().map(|d| d.join(&rel));
                out.extend(before.filter(|p| !scope.exists(p)));
            }
        }
        out.sort_unstable();
        out.dedup();
        FileShadows {
            paths: out,
            has_computed_include,
        }
    }

    /// For a quoted macro `#include F`, Clang searches the including file's parent directory first,
    /// then explicit search dirs (`self.all`), then default compiler/system dirs. Add missing
    /// candidates in `computed_dirs` (and in `self.all` for default system headers not under
    /// `self.all`).
    pub(crate) fn shadows_for_computed<'a>(
        &self,
        files: impl IntoIterator<Item = &'a Path>,
        computed_dirs: &BTreeSet<&Path>,
        scope: &Scope,
    ) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for file in files {
            let mut matched = false;
            for dir in &self.all {
                if let Some(rel) = crate::paths::relative_to(dir, file) {
                    matched = true;
                    for inc_dir in computed_dirs {
                        let cand = inc_dir.join(&rel);
                        if !scope.exists(&cand) {
                            out.push(cand);
                        }
                    }
                }
            }
            if !matched {
                // Default compiler/system header not under any explicit search dir (e.g. `iso646.h`,
                // `.../ucrt/sys/stat.h`): watch filename, 2-component tail (`sys/stat.h`), and any
                // suffix after an `include/` component across both `computed_dirs` and `self.all`.
                let mut rels: Vec<PathBuf> = Vec::new();
                let mut push_rel = |rel: PathBuf| {
                    if !rel.as_os_str().is_empty() && !rels.contains(&rel) {
                        rels.push(rel);
                    }
                };
                if let Some(name) = file.file_name() {
                    push_rel(PathBuf::from(name));
                }
                let comps: Vec<_> = file.components().collect();
                if comps.len() >= 2
                    && matches!(comps[comps.len() - 2], std::path::Component::Normal(_))
                {
                    push_rel(comps[comps.len() - 2..].iter().collect());
                }
                if let Some(pos) = comps
                    .iter()
                    .rposition(|c| c.as_os_str().eq_ignore_ascii_case("include"))
                    && pos + 1 < comps.len()
                {
                    push_rel(comps[pos + 1..].iter().collect());
                }
                let dirs = computed_dirs
                    .iter()
                    .copied()
                    .chain(self.all.iter().map(PathBuf::as_path));
                for dir in dirs {
                    for rel in &rels {
                        let cand = dir.join(rel);
                        if !scope.exists(&cand) {
                            out.push(cand);
                        }
                    }
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Missing higher-priority search-directory candidates capable of superseding each relative
    /// forced include (`-include`/`-imacros` direct or forwarded), accounting for `#include_next`
    /// chains without falsely watching lower-priority directories (A29, A36).
    pub(crate) fn shadows_for_forced(
        &self,
        args: &[String],
        includes: &[PathBuf],
        scope: &Scope,
    ) -> Vec<PathBuf> {
        let has_include_next = |file: &Path| {
            let text = fs::read(scope.resolve_disk_path(file)).unwrap_or_default();
            cluster::directive_lines(&String::from_utf8_lossy(&text))
                .into_iter()
                .any(|line| {
                    prefix::directive(&line)
                        .and_then(|d| d.strip_prefix("include_next"))
                        .is_some_and(|rest| {
                            rest.is_empty()
                                || matches!(rest.as_bytes()[0], b' ' | b'\t' | b'"' | b'<')
                        })
                })
        };
        let norm_includes: Vec<(&Path, PathBuf)> = includes
            .iter()
            .map(|p| (p.as_path(), scope.normalize(p)))
            .collect();
        let mut out = Vec::new();
        for (raw, _) in crate::parse::forced_include_entries(args) {
            let rel = Path::new(raw);
            if !rel.is_relative() {
                continue;
            }
            // Find every search directory whose `dir/rel` actually participated in `includes`
            // (a single entry normally, or multiple entries along an `#include_next` chain).
            let mut matched: Vec<(usize, &Path)> = Vec::new();
            for (i, dir) in self.all.iter().enumerate() {
                let cand_norm = scope.normalize(&dir.join(rel));
                if let Some((orig, _)) = norm_includes.iter().find(|(_, n)| *n == cand_norm) {
                    matched.push((i, orig));
                }
            }
            let watch_limit = match matched.last() {
                Some(&(last_i, last_file)) => {
                    if has_include_next(last_file) {
                        // `#include_next` chained beyond `last_i` into a host/system dir outside
                        // `self.all`: watch dirs before `-idirafter` (or past `last_i` if already
                        // in the `-idirafter` tier).
                        self.after.max(last_i)
                    } else {
                        last_i
                    }
                }
                None => {
                    // Resolved in a host/default system directory not listed in `self.all`:
                    // only directories before `-idirafter` can supersede it.
                    self.after
                }
            };
            for dir in &self.all[..watch_limit] {
                let cand = dir.join(rel);
                if !scope.exists(&cand) {
                    out.push(cand);
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Combined shadow paths for a whole file set (e.g. a persistent PCH and its dependencies).
    pub(crate) fn shadows_for_files<'a>(
        &self,
        files: impl IntoIterator<Item = &'a Path>,
        scope: &Scope,
    ) -> Vec<PathBuf> {
        let files: Vec<&Path> = files.into_iter().collect();
        let mut out = BTreeSet::new();
        let mut computed_dirs = BTreeSet::new();
        for &file in &files {
            let scan = self.shadows_scan(file, scope);
            out.extend(scan.paths);
            if scan.has_computed_include
                && let Some(parent) = file.parent()
            {
                computed_dirs.insert(parent);
            }
        }
        if !computed_dirs.is_empty() {
            out.extend(self.shadows_for_computed(files, &computed_dirs, scope));
        }
        out.into_iter().collect()
    }
}

/// `units`, those that share a PCH made to load it ([`build_with`]).
#[cfg(test)]
pub(crate) fn prepare<'a>(units: &'a [Unit], scope: &Scope) -> GroupPch<'a> {
    prepare_with_opts(units, scope, None, None)
}

/// [`prepare`] with the PCHs `store` keeps, a PCH compile per core, for the `active` units
/// ([`BuildOpts::active`]).
pub(crate) fn prepare_with_opts<'a>(
    units: &'a [Unit],
    scope: &Scope,
    store: Option<&Store>,
    active: Option<&[bool]>,
) -> GroupPch<'a> {
    let built = Mutex::new(Vec::new());
    let jobs = std::thread::available_parallelism().map_or(1, |n| n.get());
    let opts = BuildOpts {
        permits: &Permits::new(jobs),
        store,
        worker: None,
        active,
        warm_only: false,
        progress: None,
    };
    let mut result = build_with(units, scope, &opts, &|matches, pch| {
        if let Some(pch) = pch {
            built.lock().unwrap().push((matches.to_vec(), pch));
        }
    });
    for (matches, pch) in built.into_inner().unwrap() {
        for i in matches {
            use_pch(&mut result.units.to_mut()[i].args, &pch);
            result.pchs.insert(i, pch.clone());
        }
    }
    result
}

/// Takes the indices of units and the PCH that serves them, or none.
pub(crate) type Publish<'a> = dyn Fn(&[usize], Option<Arc<Pch>>) + Sync + 'a;

/// The cluster plans over some units, none of them a header of the base PCH's.
type Clusters<'a> = dyn Fn(&[usize], &BTreeSet<PathBuf>) -> Vec<cluster::ClusterPlan> + 'a;

/// What [`build_with`] shares with the rest of a build.
#[derive(Clone, Copy)]
pub(crate) struct BuildOpts<'a> {
    /// at most so many PCH compiles (and unit parses) at once
    pub permits: &'a Permits,
    /// where PCHs are kept between builds, if they are
    pub store: Option<&'a Store>,
    /// how to start a process that compiles one PCH with `libatlas_clang`, so that what the
    /// compile holds goes when it ends; without one PCHs compile in this process
    pub worker: Option<&'a crate::WorkerCommand>,
    /// the units to hand on, by index (none: all of them). The passes are those of a build of
    /// every unit, so that the store's PCHs serve the active ones; one the store lacks is not
    /// compiled for fewer than two active units.
    pub active: Option<&'a [bool]>,
    /// true only under explicit `--pch-warm`, where no consumer parse runs and singleton store
    /// probes can be skipped safely.
    pub warm_only: bool,
    /// told of each pass that ends (`--progress-jsonl`)
    pub(crate) progress: Option<&'a crate::progress::ProgressSink>,
}

fn is_active(active: Option<&[bool]>, i: usize) -> bool {
    active.is_none_or(|a| a[i])
}

/// At most so many PCH compiles and parses at once, across every group and cluster. A permit is
/// held only while one PCH compiles or one unit parses, never while waiting on other builds.
pub(crate) struct Permits {
    jobs: usize,
    free: Mutex<usize>,
    freed: Condvar,
}

impl Permits {
    pub(crate) fn new(jobs: usize) -> Self {
        Self {
            jobs: jobs.max(1),
            free: Mutex::new(jobs.max(1)),
            freed: Condvar::new(),
        }
    }

    pub(crate) fn acquire(&self) -> Permit<'_> {
        let free = self.free.lock().unwrap();
        let mut free = self.freed.wait_while(free, |n| *n == 0).unwrap();
        *free -= 1;
        Permit(self)
    }
}

pub(crate) struct Permit<'a>(&'a Permits);

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        *self.0.free.lock().unwrap() += 1;
        self.0.freed.notify_one();
    }
}

/// [`build_with`] for a build that parses no unit after it (`--pch-warm`): what the PCHs are there
/// for.
pub(crate) fn build_with_stats(
    units: &[Unit],
    scope: &Scope,
    opts: &BuildOpts,
    publish: &Publish,
) -> PchStats {
    build_with(units, scope, opts, publish).stats(None)
}

/// Builds PCHs for the groups of `units` with the same command and hands each unit to `publish`
/// once: first those in no group; then a group's as soon as no PCH they wait for can take them.
/// With a store, a unit alone in its group takes a stored PCH that fits it, and the PCHs built are
/// kept. Only the units `opts.active` marks are handed on, and a group with none builds nothing.
/// The result owns the PCHs' temporary folder.
pub(crate) fn build_with<'a>(
    units: &'a [Unit],
    scope: &Scope,
    opts: &BuildOpts,
    publish: &Publish,
) -> GroupPch<'a> {
    let mut result = GroupPch {
        units: Cow::Borrowed(units),
        dir: None,
        pchs: BTreeMap::new(),
        log: Mutex::default(),
    };
    let publish = &|lot: &[usize], pch: Option<Arc<Pch>>| {
        if let Some(pch) = &pch {
            pch.uses.served.fetch_add(lot.len(), Ordering::Relaxed);
        }
        publish(lot, pch);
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
    let any_active = |of: &[usize]| of.iter().any(|&i| is_active(opts.active, i));
    let log_init = result.log.get_mut().unwrap();
    log_init.groups = [
        groups.len(),
        groups.values().filter(|g| any_active(g)).count(),
        groups.values().filter(|g| g.len() == 1).count(),
    ];
    for ((c_mode, cwd, args), indices) in &groups {
        let mode = if *c_mode { "c" } else { "cxx" };
        let cwd_s = cwd.map(|p| p.to_string_lossy()).unwrap_or_default();
        let id = crate::records::hex16(
            [mode, cwd_s.as_ref()]
                .into_iter()
                .chain(args.iter().map(String::as_str)),
        );
        log_init
            .group_members
            .insert(id, (indices.clone(), any_active(indices)));
    }
    let mut groups: Vec<_> = groups
        .into_iter()
        // the store may hold a PCH for a unit alone
        .filter(|(_, indices)| indices.len() >= 2 || opts.store.is_some())
        .filter(|(_, indices)| any_active(indices))
        .collect();
    if !groups.is_empty() && result.directory().is_none() {
        groups.clear();
    }
    let grouped: BTreeSet<_> = groups.iter().flat_map(|g| g.1.iter().copied()).collect();
    let alone: Vec<_> = (0..units.len())
        .filter(|&i| !grouped.contains(&i) && is_active(opts.active, i))
        .collect();
    if !alone.is_empty() {
        publish(&alone, None);
    }
    let Some(dir) = result.dir.as_deref() else {
        return result;
    };
    let log = &result.log;
    let atlas_ext_ref = atlas_ext.as_deref();
    let permits = opts.permits;
    // the groups build at once, a run of them per job
    let total = groups.len();
    let per = total.div_ceil(permits.jobs);
    std::thread::scope(|s| {
        for run in groups.chunks(per) {
            s.spawn(move || {
                for ((c_mode, cwd, args), indices) in run {
                    let cwd = cwd.unwrap_or(&units[indices[0]].dir);
                    let group = Group {
                        dir,
                        cwd,
                        args,
                        compiler: compiler(*c_mode),
                        atlas_ext: atlas_ext_ref,
                        worker: opts.worker,
                        c_mode: *c_mode,
                        scope,
                        permits,
                        store: opts.store.map(|s| (s, s.group(*c_mode, cwd, args))),
                        active: opts.active,
                        warm_only: opts.warm_only,
                        progress: opts.progress,
                        first: indices[0],
                        total,
                        log,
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

/// One group's units while its passes run: those not handed on yet, and where they go.
struct Lot<'l> {
    units: &'l [Unit],
    /// the group's first unit, which names its PCHs' files
    first: usize,
    dirs: SearchDirs,
    rest: Mutex<BTreeSet<usize>>,
    publish: &'l Publish<'l>,
    active: Option<&'l [bool]>,
}

impl Lot<'_> {
    fn left(&self) -> Vec<usize> {
        self.rest.lock().unwrap().iter().copied().collect()
    }

    /// The leading prefix of the units `of`; `<x.h>` finds a project header in a `-I` folder.
    fn leading_prefix(&self, of: &[usize], scope: &Scope) -> Option<prefix::PrefixMatch> {
        let SearchDirs {
            all, quote, user, ..
        } = &self.dirs;
        prefix::select_leading_prefix(self.units, of, all, &all[*quote..*user], scope)
    }

    /// How many of `matches` are active.
    fn needed(&self, matches: &[usize]) -> usize {
        matches
            .iter()
            .filter(|&&i| is_active(self.active, i))
            .count()
    }

    /// Takes those of `matches` still left and hands the active ones on with `pch`.
    fn take(&self, matches: &[usize], pch: Option<Arc<Pch>>) {
        let taken: Vec<usize> = {
            let mut rest = self.rest.lock().unwrap();
            (matches.iter().copied())
                .filter(|i| rest.remove(i))
                .filter(|&i| is_active(self.active, i))
                .collect()
        };
        if !taken.is_empty() {
            (self.publish)(&taken, pch);
        }
    }
}

fn without(units: Vec<usize>, set: &BTreeSet<usize>) -> Vec<usize> {
    units.into_iter().filter(|i| !set.contains(i)).collect()
}

/// The units `plans` serve.
fn covering<'p>(plans: impl Iterator<Item = &'p cluster::ClusterPlan>) -> BTreeSet<usize> {
    plans.flat_map(|p| p.matches.iter().copied()).collect()
}

/// What a pass builds: whether project headers may be in it, whether its units retry without it
/// on an error, and the PCH it builds on.
#[derive(Clone, Copy)]
struct Kind<'p> {
    allow_project: bool,
    retry_on_error: bool,
    parent: Option<&'p Pch>,
}

const PREFIX: Kind = Kind {
    allow_project: true,
    retry_on_error: false,
    parent: None,
};
const SYSTEM: Kind = Kind {
    allow_project: false,
    retry_on_error: false,
    parent: None,
};
const CLUSTER: Kind = Kind {
    allow_project: true,
    retry_on_error: true,
    parent: None,
};

impl Kind<'_> {
    /// What the store files it under: `p` a leading prefix, `s` system headers, `c` a cluster.
    fn letter(self) -> char {
        match (self.retry_on_error, self.allow_project) {
            (true, _) => 'c',
            (false, true) => 'p',
            (false, false) => 's',
        }
    }

    /// The kind's name in [`PchStats`].
    fn name(self) -> &'static str {
        match (self.letter(), self.parent) {
            ('p', _) => "prefix",
            ('s', _) => "system",
            (_, None) => "cluster",
            (_, Some(_)) => "chained_cluster",
        }
    }
}

/// A PCH compiled: its path, the folder of its main file, its `-resource-dir` and its inputs.
struct Built {
    path: PathBuf,
    dir: PathBuf,
    resource: Option<String>,
    deps: Arc<[PathBuf]>,
}

struct Group<'a> {
    dir: &'a Path,
    cwd: &'a Path,
    args: &'a [String],
    compiler: Option<&'a Path>,
    atlas_ext: Option<&'a atlas_clang_ext::AtlasClangExt>,
    /// with `atlas_ext`, PCHs compile in processes this starts ([`BuildOpts::worker`])
    worker: Option<&'a crate::WorkerCommand>,
    c_mode: bool,
    scope: &'a Scope,
    permits: &'a Permits,
    /// the store, and the key of the group's command in it
    store: Option<(&'a Store, String)>,
    active: Option<&'a [bool]>,
    warm_only: bool,
    progress: Option<&'a crate::progress::ProgressSink>,
    /// its first unit, and how many groups build
    first: usize,
    total: usize,
    log: &'a Mutex<Log>,
}

impl Group<'_> {
    /// Notes how `pass` went, and gives its PCH.
    fn logged(
        &self,
        mut pass: Pass,
        kind: Kind,
        got: Result<(Pch, Outcome), Outcome>,
    ) -> Option<Pch> {
        let pch = match got {
            Ok((mut pch, how)) => {
                pch.uses = Arc::new(PchUse {
                    parent: kind.parent.map(|p| p.uses.clone()),
                    ..PchUse::default()
                });
                pass.uses = pch.uses.clone();
                pass.bytes = fs::metadata(&pch.path).map_or(0, |m| m.len());
                pass.outcome = how;
                Some(pch)
            }
            Err(why) => {
                pass.outcome = why;
                None
            }
        };
        let mut log = self.log.lock().unwrap();
        log.passed.insert(self.first);
        if let Some(progress) = self.progress {
            let outcome = match &pass.outcome {
                Outcome::Hit => "hit",
                Outcome::Compiled => "compiled",
                Outcome::LowActive => "low_active",
                Outcome::Failed(why, _) => why,
            };
            // under the lock: the counts ascend in the file
            progress.pch_progress(&pass.id, outcome, log.passed.len(), self.total);
        }
        log.passes.push(pass);
        pch
    }

    /// The PCH the store has, one that is there but no longer valid noted.
    fn found(&self, found: HitOutcome) -> Option<store::Hit> {
        if let Some(why) = found.invalid() {
            *self.log.lock().unwrap().invalid.entry(why).or_default() += 1;
        }
        match found {
            HitOutcome::Hit(hit) => Some(hit),
            _ => None,
        }
    }

    /// A group's passes: leading prefixes, each the base of `--fast-pch` clusters chained on it,
    /// unless clusters alone cover more units; clusters over the units left, built at once; then
    /// common system headers. A unit goes to `publish` once, as soon as no PCH it waits for can
    /// take it: the units in no cluster go on while the clusters build.
    fn prepare_group(&self, units: &[Unit], indices: &[usize], publish: &Publish) {
        let lot = &Lot {
            units,
            first: indices[0],
            dirs: search_dirs(self.args, self.cwd, self.c_mode),
            rest: Mutex::new(indices.iter().copied().collect()),
            publish,
            active: self.active,
        };
        if indices.len() < 2 {
            let pch = (!self.warm_only).then(|| self.stored_for(lot, indices[0]));
            return publish(indices, pch.flatten().map(Arc::new));
        }
        let cluster_ok = self.scope.fast_pch
            && (self.scope.no_ir || self.atlas_ext.is_none_or(|e| e.supports_pch_ir_fix()));
        let clusters = |of: &[usize], base: &BTreeSet<PathBuf>| {
            if !cluster_ok {
                return Vec::new();
            }
            cluster::select_clusters(units, of, &lot.dirs, self.args, self.scope, base)
        };
        let mut plans = clusters(indices, &BTreeSet::new());
        let found = lot.leading_prefix(indices, self.scope);
        let mut chained = Vec::new();
        if found
            .as_ref()
            .is_some_and(|p| p.matches.len() >= covering(plans.iter()).len())
        {
            chained = self.prefix_passes(lot, found, &clusters);
            let waiting = covering(chained.iter().map(|(_, p)| p));
            plans = clusters(&without(lot.left(), &waiting), &BTreeSet::new());
        }
        let pending = covering(chained.iter().map(|(_, p)| p).chain(&plans));
        let chained = chained.into_iter().map(|(base, p)| (Some(base), p));
        let plans = chained.chain(plans.into_iter().map(|p| (None, p)));
        std::thread::scope(|s| {
            for (idx, (base, plan)) in plans.enumerate() {
                s.spawn(move || {
                    let kind = Kind {
                        parent: base.as_deref(),
                        ..CLUSTER
                    };
                    let of = (plan.matches.len(), lot.needed(&plan.matches));
                    let name = format!("c{idx}");
                    let pch = self.build_pass(lot.first, &name, plan.text, kind, of);
                    // the units of a chained cluster that failed keep their base
                    lot.take(&plan.matches, pch.map(Arc::new).or(base));
                });
            }
            self.system_passes(lot, &without(lot.left(), &pending), "");
        });
        // the units of the clusters that failed
        self.system_passes(lot, &lot.left(), "f");
    }

    /// Leading prefix PCHs over the units left, again while one takes two units or more; with
    /// each, the clusters `clusters` finds among its units to chain on it, whose units wait.
    fn prefix_passes(
        &self,
        lot: &Lot,
        mut found: Option<prefix::PrefixMatch>,
        clusters: &Clusters<'_>,
    ) -> Vec<(Arc<Pch>, cluster::ClusterPlan)> {
        let (mut chained, mut waiting) = (Vec::new(), BTreeSet::new());
        let mut pass = 0;
        while let Some(m) = found.take() {
            let name = if pass == 0 {
                "p".to_owned()
            } else {
                format!("p{pass}")
            };
            pass += 1;
            let of = (m.matches.len(), lot.needed(&m.matches));
            let Some(pch) = self.build_pass(lot.first, &name, m.text, PREFIX, of) else {
                break;
            };
            let valid =
                prefix::filter_safe_wrappers(&m.matches, &m.wrappers, &pch.deps, self.scope);
            if valid.len() < 2 {
                break;
            }
            let pch = Arc::new(pch);
            let base = pch.deps.iter().map(|p| self.scope.normalize(p)).collect();
            let plans = clusters(&valid, &base);
            waiting.extend(covering(plans.iter()));
            lot.take(&without(valid, &waiting), Some(pch.clone()));
            chained.extend(plans.into_iter().map(|p| (pch.clone(), p)));
            let left = without(lot.left(), &waiting);
            found = lot.leading_prefix(&left, self.scope);
        }
        chained
    }

    /// Common system headers of the units `of`: a pass, then one over those it left; a PCH that
    /// fails ends the passes. Then hands on those of `of` still left.
    fn system_passes(&self, lot: &Lot, of: &[usize], tag: &str) {
        let mut seen = HashMap::new();
        let mut eligible: Vec<_> = of
            .iter()
            .filter_map(|&i| {
                let headers = candidates(&lot.units[i].file, &lot.dirs.all, &mut seen, self.scope)?;
                Some((i, headers))
            })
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
            let name = format!("{tag}{pass}");
            let of = (matches.len(), lot.needed(&matches));
            let Some(pch) = self.build_pass(lot.first, &name, text, SYSTEM, of) else {
                break;
            };
            eligible.retain(|(i, _)| matches.binary_search(i).is_err());
            lot.take(&matches, Some(Arc::new(pch)));
        }
        lot.take(of, None);
    }

    /// A stored PCH for unit `i`, alone in its group, which builds none: the largest whose text
    /// the unit's leading includes start with (a prefix) or whose headers it includes (system).
    fn stored_for(&self, lot: &Lot, i: usize) -> Option<Pch> {
        let (store, group) = self.store.as_ref()?;
        let system = candidates(
            &lot.units[i].file,
            &lot.dirs.all,
            &mut HashMap::new(),
            self.scope,
        );
        let fits = |kind: char, text: &str| match kind {
            'p' => prefix::leads_with(lot.units, i, text, &lot.dirs.all, self.scope),
            's' => system.as_ref().is_some_and(|have| {
                (text.lines())
                    .filter_map(|l| l.strip_prefix("#include <")?.strip_suffix('>'))
                    .all(|h| have.contains(h))
            }),
            _ => false,
        };
        // what it serves is not what this unit would get from a PCH of its own
        let hit = self.found(store.find(group, fits))?;
        let kind = if hit.kind == 's' { SYSTEM } else { PREFIX };
        let pass = Pass::new(format!("group_{i}_stored"), kind, (1, 1));
        self.logged(pass, kind, self.stored(hit, true))
    }

    /// The stored PCH `hit` names; with `retry_on_error`, its units retry without it on an error.
    fn stored(&self, hit: store::Hit, retry_on_error: bool) -> Result<(Pch, Outcome), Outcome> {
        let kind = Kind {
            allow_project: hit.kind != 's',
            retry_on_error,
            parent: None,
        };
        let mut pch = self.finish_pch(hit.built, kind)?;
        pch.generation_id = Some(hit.generation);
        pch.parent_generation_id = hit.parent;
        pch.manifest = Some(hit.manifest);
        Ok((pch, Outcome::Hit))
    }

    /// The PCH of `text`: the store's when it keeps one whose inputs still have their content,
    /// else compiled (on `kind.parent`) and kept there; `of` says how many units it is for, and how
    /// many of them are active: with active units, it is compiled only for two or more.
    fn build_pass(
        &self,
        first: usize,
        name: &str,
        text: String,
        kind: Kind,
        of: (usize, usize),
    ) -> Option<Pch> {
        let mut pass = Pass::new(format!("group_{first}_{name}"), kind, of);
        let got = self.make_pch(&mut pass, text, kind);
        self.logged(pass, kind, got)
    }

    fn make_pch(
        &self,
        pass: &mut Pass,
        text: String,
        kind: Kind,
    ) -> Result<(Pch, Outcome), Outcome> {
        let parent = kind.parent.map(|p| p.generation_id);
        // a PCH on one the store does not keep is not kept either
        let entry = (self.store.as_ref())
            .filter(|_| parent.is_none_or(|g| g.is_some()))
            .map(|(store, group)| {
                store.entry(group, kind.letter(), text.clone(), parent.flatten())
            });
        if let Some(hit) = entry.as_ref().and_then(|e| self.found(e.load())) {
            return self.stored(hit, kind.retry_on_error);
        }
        if self.active.is_some() && pass.needed < 2 {
            return Err(Outcome::LowActive);
        }
        let _permit = self.permits.acquire();
        let started = Instant::now();
        let (ext, lang) = if self.c_mode {
            ("h", "c-header")
        } else {
            ("hpp", "c++-header")
        };
        let pch = self.dir.join(format!("{}.pch", pass.id));
        let hpp = match &entry {
            Some(entry) => entry
                .header(ext)
                .ok_or_else(|| compile_failed("PCH 헤더 쓰기 실패"))?,
            None => {
                let hpp = pch.with_extension(ext);
                fs::write(&hpp, text).map_err(compile_failed)?;
                hpp
            }
        };
        let extra = self.chain_args(kind.parent, entry.is_some());
        let built = self.compile_built(lang, &hpp, &pch, &extra, kind);
        pass.wall_ms = millis(started);
        let mut built = built.map_err(compile_failed)?;
        if let Some(parent) = kind.parent {
            let all: BTreeSet<_> = parent
                .deps
                .iter()
                .chain(built.deps.iter())
                .cloned()
                .collect();
            built.deps = all.into_iter().collect();
        }
        let mut pch = self.finish_pch(built, kind)?;
        if let Some(entry) = entry {
            let dirs = search_dirs(self.args, self.cwd, self.c_mode);
            let mut shadows = dirs.shadows_for_files(
                std::iter::once(hpp.as_path()).chain(pch.deps.iter().map(PathBuf::as_path)),
                self.scope,
            );
            shadows.extend(dirs.shadows_for_forced(self.args, &pch.deps, self.scope));
            shadows.sort_unstable();
            shadows.dedup();
            entry.save(&mut pch, shadows);
        }
        Ok((pch, Outcome::Compiled))
    }

    fn pch_build_cwd(&self) -> Cow<'_, Path> {
        if has_relative_env_path(self.c_mode)
            && let Ok(cwd) = std::env::current_dir()
        {
            return Cow::Owned(cwd);
        }
        Cow::Borrowed(self.cwd)
    }

    fn compile_built(
        &self,
        lang: &str,
        hpp: &Path,
        pch: &Path,
        extra: &[String],
        kind: Kind,
    ) -> Result<Built, String> {
        if has_relative_env_path(self.c_mode) && has_relative_path_arg(self.args) {
            // Driver invocation can keep `.current_dir(self.cwd)` for relative CLI args while
            // overriding env vars absolutized against the process working directory.
            return self.compile(lang, hpp, pch, extra, kind.allow_project);
        }
        match (self.atlas_ext, self.worker) {
            (Some(_), Some(start)) => self.compile_via_worker(start, lang, hpp, pch, extra, kind),
            (Some(atlas), None) => self.compile_in_process(atlas, lang, hpp, pch, extra, kind),
            (None, _) => self.compile(lang, hpp, pch, extra, kind.allow_project),
        }
    }

    /// The arguments that chain a PCH on `parent`, by its stored path when the store keeps it;
    /// for a PCH the store keeps (`stored`), its inputs are checked by their digests, not their
    /// times.
    fn chain_args(&self, parent: Option<&Pch>, stored: bool) -> Vec<String> {
        let mut extra = Vec::new();
        if let Some(parent) = parent {
            let path = match (parent.generation_id, &self.store) {
                (Some(g), Some((store, _))) => store.pch_path(&g),
                _ => parent.path.clone(),
            };
            extra.extend(["-include-pch".into(), path.to_string_lossy().into_owned()]);
        }
        if stored {
            extra.extend(["-Xclang", "-fno-pch-timestamp"].map(String::from));
        }
        extra
    }

    /// `hpp` compiled to `pch` by the driver with the group's command and `extra`; with
    /// `allow_project` false, an error when a project header is in it.
    fn compile(
        &self,
        lang: &str,
        hpp: &Path,
        pch: &Path,
        extra: &[String],
        allow_project: bool,
    ) -> Result<Built, String> {
        let compiler = self.compiler.ok_or("clang 드라이버 없음")?;
        let depfile = pch.with_extension("d");
        let env_overrides: Vec<(&str, String)> = std::env::current_dir()
            .ok()
            .map(|base| {
                ["CPATH", "C_INCLUDE_PATH", "CPLUS_INCLUDE_PATH"]
                    .into_iter()
                    .filter_map(|name| {
                        let val = std::env::var(name).ok().filter(|v| !v.is_empty())?;
                        std::env::split_paths(&val)
                            .any(|d| d.is_relative())
                            .then(|| (name, absolutize_env_list(&val, &base)))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let compile = |instantiate: bool| {
            let mut cmd = Command::new(compiler);
            cmd.current_dir(self.cwd);
            for (k, v) in &env_overrides {
                cmd.env(k, v);
            }
            cmd.args(self.args)
                .args(extra)
                .args(instantiate.then_some(INSTANTIATE))
                .args(["-MMD", "-MP", "-MF"])
                .arg(&depfile)
                .args(["-Xclang", "-detailed-preprocessing-record"])
                .args(["-x", lang])
                .arg(hpp)
                .args(["-Wno-error", "-o"])
                .arg(pch)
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
        let done = |out: std::io::Result<std::process::Output>| {
            let out = out.map_err(|e| format!("{}: {e}", compiler.display()))?;
            match out.status.success() {
                true => Ok(out),
                false => Err(said(&out)),
            }
        };
        done(compiled)?;
        let dir = hpp.parent().ok_or("PCH 폴더 없음")?;
        // -MP exposes project headers. The PCH input table includes nested system headers
        // skipped by libclang's per-TU inclusion walk.
        if !(allow_project
            || fs::read_to_string(&depfile).is_ok_and(|d| !d.lines().any(|l| l.ends_with(':'))))
        {
            return Err("시스템 PCH에 프로젝트 헤더가 들어감".into());
        }
        let mut info = Command::new(compiler);
        let info = done(info.arg("-module-file-info").arg(pch).output())?;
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
            .filter(|p| !p.starts_with(dir))
            .collect();
        let (path, dir) = (pch.to_path_buf(), dir.to_path_buf());
        Ok(Built {
            path,
            dir,
            resource,
            deps,
        })
    }

    /// The arguments `libatlas_clang` compiles `hpp` to `pch` with: the group's command and
    /// `extra`.
    fn pch_compile_args(
        &self,
        lang: &str,
        hpp: &Path,
        pch: &Path,
        extra: &[String],
    ) -> Vec<String> {
        let mut args = Vec::with_capacity(self.args.len() + extra.len() + 10);
        args.push(if self.c_mode { "clang" } else { "clang++" }.to_owned());
        args.extend(self.args.iter().cloned());
        args.extend(extra.iter().cloned());
        if !self.c_mode {
            args.push(INSTANTIATE.to_owned());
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
        args
    }

    /// [`Self::compile`] by `libatlas_clang`.
    fn compile_in_process(
        &self,
        atlas: &atlas_clang_ext::AtlasClangExt,
        lang: &str,
        hpp: &Path,
        pch: &Path,
        extra: &[String],
        kind: Kind,
    ) -> Result<Built, String> {
        let args = self.pch_compile_args(lang, hpp, pch, extra);
        let dir = hpp.parent().ok_or("PCH 폴더 없음")?;
        let build_cwd = self.pch_build_cwd();
        let built = atlas.build_pch(&args, &build_cwd, kind.allow_project, dir)?;
        Ok(Built {
            path: pch.to_path_buf(),
            dir: dir.to_path_buf(),
            resource: built.resource,
            deps: built.deps.into(),
        })
    }

    /// [`Self::compile_in_process`] in a process `start` starts, so that what the compile holds
    /// goes when it ends.
    fn compile_via_worker(
        &self,
        start: &crate::WorkerCommand,
        lang: &str,
        hpp: &Path,
        pch: &Path,
        extra: &[String],
        kind: Kind,
    ) -> Result<Built, String> {
        let args = self.pch_compile_args(lang, hpp, pch, extra);
        let dir = hpp.parent().ok_or("PCH 폴더 없음")?;
        let build_cwd = self.pch_build_cwd();
        let (resource, deps) =
            crate::worker::run_pch_build(start, &args, &build_cwd, kind.allow_project, dir)?;
        Ok(Built {
            path: pch.to_path_buf(),
            dir: dir.to_path_buf(),
            resource,
            deps: deps.into(),
        })
    }

    fn finish_pch(&self, built: Built, kind: Kind) -> Result<Pch, Outcome> {
        let Built {
            path,
            dir,
            resource,
            deps,
        } = built;
        if c_system_pch_triggers_msvc_intrin_tax(
            self.c_mode,
            kind.allow_project,
            self.args,
            self.scope,
            resource.as_deref(),
            &deps,
        ) {
            let why = "C 시스템 PCH가 MSVC intrinsic 헤더를 읽게 함";
            return Err(Outcome::Failed("msvc_intrin_tax", why.into()));
        }
        let any_in_scope = deps.iter().any(|p| is_in_scope(p, self.scope));
        let has_excluded = any_in_scope
            && deps.iter().any(|p| {
                crate::paths::relative_to(&self.scope.root, p)
                    .is_some_and(|rel| self.scope.excluded(&rel))
            });
        let loaded_pp_mode = if !any_in_scope {
            LoadedPpMode::SkipAll
        } else if !has_excluded {
            LoadedPpMode::SkipSystem
        } else {
            LoadedPpMode::Full
        };
        Ok(Pch {
            resource,
            path,
            dir,
            // Only C PCHs use excludeDeclarationsFromPCH: in C++, libclang switches to
            // ASTUnit::TopLevelDecls, which surfaces implicit template instantiations.
            external_only: self.c_mode && !any_in_scope,
            loaded_pp_mode,
            retry_on_error: kind.retry_on_error,
            has_excluded,
            generation_id: None,
            parent_generation_id: None,
            manifest: None,
            uses: Arc::default(),
            deps,
        })
    }
}

impl Pass {
    fn new(id: String, kind: Kind, (units, needed): (usize, usize)) -> Self {
        Self {
            id,
            kind: kind.name(),
            units,
            needed,
            wall_ms: 0,
            bytes: 0,
            outcome: Outcome::LowActive,
            uses: Arc::default(),
        }
    }
}

/// The first error a compiler that failed wrote, else how it ended.
fn said(out: &std::process::Output) -> String {
    let log = String::from_utf8_lossy(&out.stderr);
    let error = log.lines().find(|l| l.contains("error"));
    error.map_or_else(|| out.status.to_string(), str::to_owned)
}

/// The templates the headers use are instantiated once, in the PCH, where the compiler can.
const INSTANTIATE: &str = "-fpch-instantiate-templates";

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
