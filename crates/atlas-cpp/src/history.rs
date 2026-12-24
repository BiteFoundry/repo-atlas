//! C/C++ history (C3-1): one snapshot per commit, turned into the deltas of docs/DATA-SCHEMA.md
//! 6장 the way the Rust extractor does (`atlas_common::history`).
//!
//! - each commit is checked out in one temporary worktree, one commit after another; its path is
//!   the same each run, so the CMake build folder made for it (named after the worktree's path)
//!   is found again next time
//! - compile commands per commit, in the order of a single build: a file given
//!   (`--compile-commands`, atlas.toml), the commit's own `compile_commands.json` (folder or
//!   `build/`), a CMake configure of the commit, else the untracked compile commands of the
//!   repository folder (`bear -- make`). A file made for the repository folder is reused with its
//!   paths moved into the worktree. CMake configures again only when what it reads changed
//!   ([`configure_digest`])
//! - units are parsed through the parse cache ([`crate::cache`]): a commit parses only the units
//!   whose compile command or read files changed
//!
//! Commits go one after another (not `--jobs` at a time like Rust's): with the cache a commit
//! after the first parses few units, and those use the `--jobs` parsing processes.
use crate::cache::{Cache, Stats};
use crate::progress::ProgressSink;
use crate::{BuildReport, Built, Extra, Options, compdb};
use anyhow::{Context, bail};
use atlas_common::cdb_path::{PathMap, Syntax, command_syntax, split_command, split_windows};
use atlas_common::git::{first_parent, is_ancestor, rev_parse, run as git};
use atlas_common::history::{self, Step};
use atlas_model::schema::{Atlas, BaseCommit};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Which commits.
pub enum Range {
    /// `A..B`: snapshot A, then each first-parent commit up to B
    Commits(String),
    /// the last N first-parent commits (`HEAD~N..HEAD`)
    Last(usize),
    /// data with history (checked by the caller): the first-parent commits after its last one,
    /// up to `to` (HEAD)
    Append {
        data: Box<Atlas>,
        to: Option<String>,
    },
}

pub struct HistoryOptions<'a> {
    /// `dir` is the repository; `commit` is not used (each snapshot gets its own)
    pub options: Options<'a>,
    pub range: Range,
    pub cache: Option<&'a Cache>,
}

/// How one commit got its compile commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Commands {
    /// the commit's own file (`--compile-commands` in the repository, `compile_commands.json`)
    Tracked,
    /// CMake configured the commit
    Configured,
    /// CMake's last configure still holds: nothing it reads changed
    ConfigureKept,
    /// the repository folder's file, its paths moved into the worktree
    Reused,
}

impl Commands {
    pub fn label(self) -> &'static str {
        match self {
            Self::Tracked => "커밋의 컴파일 명령",
            Self::Configured => "CMake configure",
            Self::ConfigureKept => "configure 그대로",
            Self::Reused => "폴더의 컴파일 명령 다시 씀",
        }
    }
}

/// One commit of the run.
#[derive(Debug, Clone)]
pub struct StepNote {
    pub sha: String,
    pub commands: Commands,
    pub cache: Option<Stats>,
    pub seconds: f64,
}

pub enum Outcome {
    Built(Box<HistoryBuilt>),
    /// `Append` found no commit after the data's last one
    UpToDate {
        last: String,
    },
}

pub struct HistoryBuilt {
    /// the data with its history; the last snapshot's report; the step times summed
    pub built: Built,
    /// snapshots extracted
    pub snapshots: usize,
    /// with `Append`: the data's commits after it
    pub commits_total: Option<usize>,
    pub steps: Vec<StepNote>,
}

fn path_hash(p: &Path) -> anyhow::Result<u64> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::path::absolute(p)?.hash(&mut h);
    Ok(h.finish())
}

/// Candidate worktree folder names (`stable`, `fallback`) for C/C++ history. `stable` is the same
/// each run (from the repository's path), so the CMake build folder named after the worktree's path
/// is found again next time; `fallback` scopes the path to this process when another run holds
/// `stable`.
fn worktree_names(repo: &Path) -> anyhow::Result<(String, String)> {
    let stable = format!("repo-atlas-wt-{:016x}-cpp", path_hash(repo)?);
    let mine = format!("repo-atlas-wt-{}-cpp", std::process::id());
    Ok((stable, mine))
}

/// Files CMake reads when it configures: the CMake scripts, presets and `configure_file` inputs
/// (`*.in` by custom).
fn cmake_input(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name == "CMakeLists.txt"
        || name == "CMakePresets.json"
        || name == "CMakeUserPresets.json"
        || name.ends_with(".cmake")
        || name.ends_with(".in")
}

/// What a configure of the checkout at `dir` depends on: the CMake arguments, the compiler
/// variables of the environment, every tracked path (a `file(GLOB)` sees a new file) and the
/// content of the files `cmake_input` names. Equal digests give the same compile commands.
pub fn configure_digest(dir: &Path, args: &[String]) -> anyhow::Result<String> {
    let mut h = Sha256::new();
    for a in args {
        h.update(a.as_bytes());
        h.update([0]);
    }
    for v in [
        "CC", "CXX", "CFLAGS", "CXXFLAGS", "CPPFLAGS", "LDFLAGS", "PATH",
    ] {
        h.update(v.as_bytes());
        h.update(std::env::var(v).unwrap_or_default().as_bytes());
        h.update([0]);
    }
    let list = git(dir, &["ls-files", "-s", "-z"])?;
    for entry in list.split('\0').filter(|e| !e.is_empty()) {
        // `mode blob stage\tpath`
        let Some((meta, path)) = entry.split_once('\t') else {
            continue;
        };
        h.update(path.as_bytes());
        if cmake_input(path) {
            h.update(meta.as_bytes());
        }
        h.update([0]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// The compile commands of each commit.
struct Plan {
    root: PathBuf,
    /// `--compile-commands` or atlas.toml's, as given
    given: Option<PathBuf>,
    /// what a single build of the repository folder would read when nothing is given
    found: Option<PathBuf>,
    cmake_args: Vec<String>,
    /// [`tracked_dirs`] of `root`
    tracked: HashSet<String>,
}

const STAMP: &str = ".repo-atlas-configure";

impl Plan {
    /// The compile commands for the checkout at `wt` (and the CMake build folder when CMake made
    /// them).
    fn commands(&self, wt: &Path) -> anyhow::Result<(PathBuf, Option<PathBuf>, Commands)> {
        if let Some(g) = &self.given {
            let rel = if g.is_absolute() {
                g.strip_prefix(&self.root).ok().map(Path::to_path_buf)
            } else {
                Some(g.clone())
            };
            if let Some(r) = rel.filter(|r| wt.join(r).is_file()) {
                return Ok((self.mapped(&wt.join(r), wt)?, None, Commands::Tracked));
            }
            let g = if g.is_relative() {
                self.root.join(g)
            } else {
                g.clone()
            };
            return Ok((self.mapped(&g, wt)?, None, Commands::Reused));
        }
        for f in ["compile_commands.json", "build/compile_commands.json"] {
            if wt.join(f).is_file() {
                return Ok((self.mapped(&wt.join(f), wt)?, None, Commands::Tracked));
            }
        }
        if wt.join("CMakeLists.txt").is_file() {
            return self.configure(wt);
        }
        if let Some(f) = &self.found {
            return Ok((self.mapped(f, wt)?, None, Commands::Reused));
        }
        bail!(
            "{}에 compile_commands.json도 CMakeLists.txt도 없음. CMake가 아니면 bear -- make 같은 도구로 컴파일 명령을 만들고 --compile-commands로 줄 것",
            self.root.display()
        )
    }

    fn configure(&self, wt: &Path) -> anyhow::Result<(PathBuf, Option<PathBuf>, Commands)> {
        let build = compdb::build_dir(wt, None)?;
        let digest = configure_digest(wt, &self.cmake_args)?;
        let cc = build.join("compile_commands.json");
        let stamp = build.join(STAMP);
        if cc.is_file() && std::fs::read_to_string(&stamp).ok().as_deref() == Some(&digest) {
            return Ok((cc, Some(build), Commands::ConfigureKept));
        }
        let _ = std::fs::remove_file(&stamp);
        let cc = compdb::cmake_configure(wt, &build, &self.cmake_args)?;
        std::fs::write(&stamp, &digest)
            .with_context(|| format!("{} 쓰기 실패", stamp.display()))?;
        Ok((cc, Some(build), Commands::Configured))
    }

    /// `file` with the repository folder's paths moved into the worktree `wt`, written next to
    /// the worktree; entries of files the commit does not have are left out. Paths under a
    /// command's own folder inside the repository stay where they are when git tracks nothing in
    /// it (a build folder).
    fn mapped(&self, file: &Path, wt: &Path) -> anyhow::Result<PathBuf> {
        let text = std::fs::read_to_string(file)
            .with_context(|| format!("{} 읽기 실패", file.display()))?;
        let mut entries: Vec<serde_json::Value> = serde_json::from_str(&text)
            .with_context(|| format!("{} 형식 오류 (JSON compilation database)", file.display()))?;
        let root = self.root.to_string_lossy().into_owned();
        let wt_s = wt.to_string_lossy().into_owned();
        remap_entries(&mut entries, &root, &wt_s, &self.tracked);
        entries.retain(|e| {
            let dir = Path::new(e["directory"].as_str().unwrap_or(""));
            let f = Path::new(e["file"].as_str().unwrap_or(""));
            let f = if f.is_absolute() {
                f.to_path_buf()
            } else {
                dir.join(f)
            };
            !f.starts_with(wt) || f.is_file()
        });
        let out_dir = std::env::temp_dir().join(format!("repo-atlas-cc-{:016x}", path_hash(wt)?));
        std::fs::create_dir_all(&out_dir)
            .with_context(|| format!("{} 만들기 실패", out_dir.display()))?;
        let out = out_dir.join("compile_commands.json");
        std::fs::write(&out, serde_json::to_string_pretty(&entries)?)
            .with_context(|| format!("{} 쓰기 실패", out.display()))?;
        Ok(out)
    }
}

/// A folder relative to the repository, as [`tracked_dirs`] has it.
fn folded(dir: &str) -> String {
    if cfg!(windows) {
        dir.to_lowercase()
    } else {
        dir.to_owned()
    }
}

/// The folders of `root` git tracks a file in, relative to it.
fn tracked_dirs(root: &Path) -> anyhow::Result<HashSet<String>> {
    let mut dirs = HashSet::new();
    for path in git(root, &["ls-files", "-z"])?.split('\0') {
        let mut path = path;
        while let Some((dir, _)) = path.rsplit_once('/') {
            if !dirs.insert(folded(dir)) {
                break;
            }
            path = dir;
        }
    }
    Ok(dirs)
}

fn is_abs_str(p: &str) -> bool {
    p.starts_with('/')
        || p.starts_with('\\')
        || (p.len() >= 2 && p.as_bytes()[0].is_ascii_alphabetic() && p.as_bytes()[1] == b':')
}

/// Resolves relative `rel` against `base`. When `..` follows a symlink (so `absolute_resolving_links`
/// leaves `..` uncollapsed), canonicalizes the deepest existing prefix on disk so links targeting
/// inside the repository still map into the worktree (even when `root` itself lies under a symlink
/// like `/var -> /private/var`) while links escaping outside stay intact.
fn resolve_rel(base: &str, rel: &str, root: &str, canon_root: Option<&str>) -> String {
    let resolved = crate::parse::absolute_resolving_links(Path::new(base), rel);
    if resolved.split(['/', '\\']).any(|s| s == "..") {
        let mut tail = Vec::new();
        let mut cur = Path::new(&resolved);
        loop {
            if let Ok(real) = std::fs::canonicalize(cur) {
                let mut full = real;
                for part in tail.into_iter().rev() {
                    full.push(part);
                }
                let full_s = full.to_string_lossy().replace('\\', "/");
                let full_s = full_s.strip_prefix("//?/").unwrap_or(&full_s);
                if let Some(cr) = canon_root {
                    if full_s == cr {
                        return root.to_owned();
                    }
                    if let Some(rest) = full_s.strip_prefix(cr).filter(|r| r.starts_with('/')) {
                        return format!("{root}{rest}");
                    }
                }
                return full_s.to_owned();
            }
            let Some(name) = cur.file_name() else {
                break;
            };
            tail.push(name.to_os_string());
            let Some(parent) = cur.parent() else {
                break;
            };
            cur = parent;
        }
    }
    resolved.replace('\\', "/")
}

/// Options that take a path either as the next argument or directly attached.
const PATH_OPTS: [&str; 24] = [
    "-isystem-after",
    "-isystem",
    "-iquote",
    "-idirafter",
    "--sysroot",
    "-resource-dir",
    "-isysroot",
    "-ivfsoverlay",
    "-include-pch",
    "-include",
    "-imacros",
    "-imsvc",
    "/imsvc",
    "/external:I",
    "-I",
    "/I",
    "-F",
    "/FI",
    "-FI",
    "-B",
    "-L",
    "-o",
    "-MF",
    "/Fo",
];

/// Options that take a path after `=`.
const EQ_PATH_OPTS: [&str; 2] = ["--sysroot=", "-resource-dir="];

/// The paths of `entries` under `root` moved under `wt_s`, but those under a command's folder that
/// actually exists in `root`, is not among `tracked`, and is not a folder of the historical `wt_s`
/// checkout (an untracked build folder). A `command` becomes the `arguments` it splits into.
fn remap_entries(
    entries: &mut [serde_json::Value],
    root: &str,
    wt_s: &str,
    tracked: &HashSet<String>,
) {
    let plain = |p: &str| p.replace('\\', "/").trim_end_matches('/').to_owned();
    let root_plain = plain(root);
    let canon_root = std::fs::canonicalize(root).ok().map(|p| {
        let s = p.to_string_lossy().replace('\\', "/");
        s.strip_prefix("//?/")
            .unwrap_or(&s)
            .trim_end_matches('/')
            .to_owned()
    });
    let canon_root_ref = canon_root.as_deref().filter(|cr| *cr != root_plain);
    let keep_dirs: HashSet<String> = (entries.iter())
        .filter_map(|e| e["directory"].as_str())
        .filter(|d| {
            crate::paths::relative_to(Path::new(root), Path::new(d)).is_some_and(|rel| {
                !rel.is_empty()
                    && !tracked.contains(&folded(&rel))
                    && Path::new(root).join(&rel).is_dir()
                    && !Path::new(wt_s).join(&rel).is_dir()
            })
        })
        .map(plain)
        .collect();
    let mut rules: Vec<(String, String)> =
        keep_dirs.iter().map(|d| (d.clone(), d.clone())).collect();
    rules.push((root_plain.clone(), plain(wt_s)));
    // the first rule that fits is taken: the deepest folder's
    rules.sort_by_key(|(from, _)| std::cmp::Reverse(from.len()));
    rules.dedup();
    let map = PathMap { rules };
    for e in entries.iter_mut() {
        let orig_dir = e["directory"].as_str().map(plain);
        let kept_dir = orig_dir.as_deref().filter(|d| keep_dirs.contains(*d));
        let rel_ctx = kept_dir.map(|base| (base, root_plain.as_str(), canon_root_ref));
        if let Some(s) = e["directory"].as_str() {
            e["directory"] = map.apply_str(s).into();
        }
        for k in ["file", "output"] {
            if let Some(s) = e[k].as_str() {
                let mapped = if let Some((base, r, cr)) = rel_ctx
                    && !is_abs_str(s)
                {
                    let resolved = resolve_rel(base, s, r, cr);
                    let moved = map.apply_str(&resolved);
                    if moved != resolved {
                        moved
                    } else {
                        map.apply_str(s)
                    }
                } else {
                    map.apply_str(s)
                };
                e[k] = mapped.into();
            }
        }
        if e["arguments"].is_null()
            && let Some(command) = e["command"].as_str()
        {
            e["arguments"] = match command_syntax(command) {
                Syntax::Gnu => split_command(command),
                Syntax::Windows => split_windows(command),
            }
            .into();
        }
        if let Some(entry) = e.as_object_mut() {
            entry.remove("command");
        }
        let mut expect_path = false;
        for (idx, a) in (e.get_mut("arguments").and_then(|a| a.as_array_mut()))
            .into_iter()
            .flatten()
            .enumerate()
        {
            if let Some(s) = a.as_str() {
                if expect_path {
                    expect_path = false;
                    let mapped = if let Some((base, r, cr)) = rel_ctx
                        && !is_abs_str(s)
                    {
                        let resolved = resolve_rel(base, s, r, cr);
                        let moved = map.apply_str(&resolved);
                        if moved != resolved {
                            moved
                        } else {
                            map_argument(&map, s, rel_ctx, idx)
                        }
                    } else {
                        map_argument(&map, s, rel_ctx, idx)
                    };
                    *a = mapped.into();
                } else if PATH_OPTS.contains(&s) {
                    expect_path = true;
                } else {
                    *a = map_argument(&map, s, rel_ctx, idx).into();
                }
            }
        }
    }
}

/// `arg` with the path it is, or has after its option or `=`, mapped: `/repo/a.cc`, `-I/repo/inc`,
/// `-DDIR="/repo/data"`. When `rel_ctx` is set, relative paths that escape the kept build folder
/// into `root` are resolved against `kept_dir` before mapping.
fn map_argument(
    map: &PathMap,
    arg: &str,
    rel_ctx: Option<(&str, &str, Option<&str>)>,
    idx: usize,
) -> String {
    let joined = PATH_OPTS
        .iter()
        .chain(std::iter::once(&"@"))
        .filter_map(|o| arg.starts_with(o).then_some(o.len()));
    let value = ["=", "=\""].map(|eq| arg.find(eq).map(|at| at + eq.len()));
    for at in std::iter::once(0)
        .chain(joined.clone())
        .chain(value.into_iter().flatten())
    {
        let (option, path) = arg.split_at(at);
        // the quote that closes `="` is not the path's
        let (path, quote) = match path.strip_suffix('"') {
            Some(p) if option.ends_with('"') => (p, "\""),
            _ => (path, ""),
        };
        let mapped = map.apply_str(path);
        if mapped != path {
            return format!("{option}{mapped}{quote}");
        }
    }
    if let Some((base, r, cr)) = rel_ctx {
        let matched_prefix = EQ_PATH_OPTS
            .iter()
            .filter_map(|o| arg.starts_with(o).then_some(o.len()))
            .chain(joined)
            .max();
        if let Some(at) = matched_prefix {
            let (option, path) = arg.split_at(at);
            if !path.is_empty() && !is_abs_str(path) {
                let resolved = resolve_rel(base, path, r, cr);
                let mapped = map.apply_str(&resolved);
                if mapped != resolved {
                    return format!("{option}{mapped}");
                }
            }
            return arg.to_owned();
        }
        if idx > 0 && !arg.starts_with('-') && !is_abs_str(arg) {
            let resolved = resolve_rel(base, arg, r, cr);
            let mapped = map.apply_str(&resolved);
            if mapped != resolved {
                return mapped;
            }
        }
    }
    arg.to_owned()
}

/// Per-step times summed.
fn summed(times: Vec<(&'static str, f64)>) -> Vec<(&'static str, f64)> {
    let mut out: Vec<(&'static str, f64)> = Vec::new();
    for (k, v) in times {
        match out.iter_mut().find(|(n, _)| *n == k) {
            Some((_, s)) => *s += v,
            None => out.push((k, v)),
        }
    }
    out
}

/// Builds the history of `h.options.dir`.
pub fn build_history(h: &HistoryOptions) -> anyhow::Result<Outcome> {
    let (root, prev, shas) = match commits(&h.options.dir, &h.range)? {
        Ok(found) => found,
        Err(done) => return Ok(done),
    };
    let data = match &h.range {
        Range::Append { data, .. } => Some(Atlas::clone(data)),
        _ => None,
    };
    let found = (&*root, prev.as_deref(), &*shas);
    build_commits(&h.options, h.cache, found, data, None)
}

/// [`build_history`] taking `Range::Append`'s data instead of a copy of it.
pub fn build_history_owned(h: HistoryOptions) -> anyhow::Result<Outcome> {
    build_history_owned_with_progress(h, None)
}

/// [`build_history_owned`] with an optional live JSONL progress sink (`--progress-jsonl`).
pub fn build_history_owned_with_progress(
    h: HistoryOptions,
    progress: Option<&ProgressSink>,
) -> anyhow::Result<Outcome> {
    let (root, prev, shas) = match commits(&h.options.dir, &h.range)? {
        Ok(found) => found,
        Err(done) => return Ok(done),
    };
    let data = match h.range {
        Range::Append { data, .. } => Some(*data),
        _ => None,
    };
    let found = (&*root, prev.as_deref(), &*shas);
    build_commits(&h.options, h.cache, found, data, progress)
}

/// An error in `range` for the repository at `dir`, as a build of it gives before its first commit.
pub fn check_range(dir: &Path, range: &Range) -> anyhow::Result<()> {
    commits(dir, range).map(drop)
}

/// The repository folder, the commit before the first one built and the commits to build; Err:
/// nothing to build.
type Found = (PathBuf, Option<String>, Vec<String>);
type Commits = (Option<String>, Vec<String>);

fn commits(dir: &Path, range: &Range) -> anyhow::Result<Result<Found, Outcome>> {
    let root = crate::paths::normalize_path(dir, false);
    if !root.is_dir() {
        bail!("{} 폴더가 없음", dir.display());
    }
    let (prev, shas) = match range {
        Range::Commits(r) => {
            let Some((from, to)) = r.split_once("..") else {
                bail!("--commits는 A..B 형식")
            };
            let base = rev_parse(&root, from)?;
            let mut shas = vec![base.clone()];
            shas.extend(first_parent(&root, &base, to)?);
            (None, shas)
        }
        Range::Last(n) => {
            let base = rev_parse(&root, &format!("HEAD~{n}"))?;
            let mut shas = vec![base.clone()];
            shas.extend(first_parent(&root, &base, "HEAD")?);
            (None, shas)
        }
        Range::Append { data, to } => match after_data(&root, data, to.as_deref())? {
            Ok(found) => found,
            Err(done) => return Ok(Err(done)),
        },
    };
    Ok(Ok((root, prev, shas)))
}

/// For `Range::Append`: the data's last commit and the first-parent commits after it up to `to`;
/// Err: there are none.
fn after_data(
    root: &Path,
    data: &Atlas,
    to: Option<&str>,
) -> anyhow::Result<Result<Commits, Outcome>> {
    let Some(last) = data.commits().last().map(|c| c.sha.clone()) else {
        bail!(
            "기존 데이터에 커밋 히스토리가 없어 이어 붙일 곳을 모름. 처음 한 번은 --commits A..B 또는 --last N으로 만들 것"
        );
    };
    let end_rev = to.unwrap_or("HEAD");
    let last_full = rev_parse(root, &last)
        .with_context(|| format!("기존 데이터의 마지막 커밋 {last}을 저장소에서 찾지 못함"))?;
    let end = rev_parse(root, end_rev)?;
    if last_full == end {
        return Ok(Err(Outcome::UpToDate { last }));
    }
    if !is_ancestor(root, &last_full, &end)? {
        bail!(
            "기존 데이터의 마지막 커밋 {last}이 {end_rev}({})의 조상이 아님. 히스토리를 다시 썼거나(rebase, force push) 다른 브랜치임. --commits로 처음부터 다시 만들 것",
            &end[..last.len().min(end.len())]
        );
    }
    let list = first_parent(root, &last_full, &end)?;
    let joined = match list.first() {
        Some(first) => git(root, &["rev-parse", &format!("{first}^1")])?.trim() == last_full,
        None => false,
    };
    if !joined {
        bail!(
            "기존 데이터의 마지막 커밋 {last}이 {end_rev}의 first-parent 줄기에 없음(머지된 옆 브랜치의 커밋). --commits로 처음부터 다시 만들 것"
        );
    }
    Ok(Ok((Some(last_full), list)))
}

fn build_commits(
    o: &Options,
    cache: Option<&Cache>,
    (root, prev, shas): (&Path, Option<&str>, &[String]),
    data: Option<Atlas>,
    progress: Option<&ProgressSink>,
) -> anyhow::Result<Outcome> {
    let cpp = o.config.cpp.clone().unwrap_or_default();
    let given = o
        .compile_commands
        .clone()
        .or_else(|| cpp.compile_commands.as_ref().map(PathBuf::from));
    let plan = Plan {
        found: if given.is_none() {
            compdb::find(root, None)?
        } else {
            None
        },
        given,
        root: root.to_path_buf(),
        cmake_args: cpp.cmake_args.clone(),
        tracked: tracked_dirs(root)?,
    };

    let total = shas.len();
    let (stable, mine) = worktree_names(root)?;
    let wt = atlas_common::git::Worktree::add(root, &stable, &mine, &shas[0])?;
    // the repository folder may be a folder inside the git repository
    let prefix = git(root, &["rev-parse", "--show-prefix"])?
        .trim()
        .to_string();
    let checkout = wt.path().join(&prefix);
    let commits_before = data.is_some();
    let mut out = data.map(|d| {
        let prev = history::last_snapshot(&d);
        history::Append::new(d, prev, None)
    });
    let mut report = BuildReport::default();
    let mut tcl = crate::tcl_bridge::ResolvedTclBridge::default();
    let mut py = crate::py_bridge::ResolvedPyBridge::default();
    let mut times = Vec::new();
    let mut notes = Vec::with_capacity(total);
    for (i, sha) in shas.iter().enumerate() {
        let t = Instant::now();
        if i > 0 {
            git(wt.path(), &["checkout", "--quiet", "--detach", sha])?;
        }
        let (commit, how, b) =
            plan.build_commit(&checkout, o, (cache, progress), sha, &mut times)?;
        let seconds = t.elapsed().as_secs_f64();
        let stats = b.report.cache.clone();
        eprintln!(
            "[{}/{total}] {} {seconds:.1}초 ({}{})  {}",
            i + 1,
            commit.sha,
            how.label(),
            stats
                .as_ref()
                .map(|s| format!(", 캐시에서 {}, 새로 파싱 {}", s.hits, s.parsed))
                .unwrap_or_default(),
            commit.title.as_deref().unwrap_or("")
        );
        if let Some(p) = progress {
            p.commit_progress(i + 1, total, &commit.sha);
        }
        notes.push(StepNote {
            sha: commit.sha.clone(),
            commands: how,
            cache: stats,
            seconds,
        });
        times.extend(b.times);
        report = b.report;
        tcl = b.tcl;
        py = b.py;
        let before = i.checked_sub(1).map(|j| shas[j].as_str()).or(prev);
        add_snapshot(&mut out, root, before, sha, commit, b.atlas)?;
    }
    drop(wt);

    let atlas = out.context("기준 스냅샷")?.finish();
    let commits_total = commits_before.then(|| atlas.commits().len());
    report.cache = sum_stats(&notes);
    Ok(Outcome::Built(Box::new(HistoryBuilt {
        built: Built {
            atlas,
            tcl,
            py,
            report,
            times: summed(times),
        },
        snapshots: total,
        commits_total,
        steps: notes,
    })))
}

impl Plan {
    fn build_commit(
        &self,
        checkout: &Path,
        o: &Options,
        (cache, progress): (Option<&Cache>, Option<&ProgressSink>),
        sha: &str,
        times: &mut Vec<(&'static str, f64)>,
    ) -> anyhow::Result<(BaseCommit, Commands, Built)> {
        let commit = atlas_common::git::commit(&self.root, sha)?;
        let tc = Instant::now();
        let (cc, cmake_build, how) = self
            .commands(checkout)
            .with_context(|| format!("커밋 {sha}의 컴파일 명령"))?;
        times.push(("컴파일 명령 찾기와 configure", tc.elapsed().as_secs_f64()));
        let step = Options {
            dir: checkout.to_path_buf(),
            compile_commands: Some(cc),
            jobs: o.jobs,
            worker: o.worker,
            repo: o.repo.clone(),
            commit: commit.clone(),
            config: o.config,
        };
        let b = crate::build_with(
            &step,
            &Extra {
                cache,
                cmake_build,
                progress,
                ..Extra::default()
            },
        )
        .with_context(|| format!("커밋 {sha}"))?;
        Ok((commit, how, b))
    }
}

/// Adds commit `sha`'s snapshot to the history: its first one when nothing is `before` it, else
/// a step with the files changed since.
fn add_snapshot(
    out: &mut Option<history::Append<'static>>,
    root: &Path,
    before: Option<&str>,
    sha: &str,
    commit: BaseCommit,
    atlas: Atlas,
) -> anyhow::Result<()> {
    let Some(before) = before else {
        *out = Some(history::Append::from_base(atlas));
        return Ok(());
    };
    let diff = git(root, &["diff", "--numstat", "--no-renames", before, sha])?;
    let files = history::numstat(&diff);
    out.as_mut().context("기준 스냅샷")?.push(Step {
        commit,
        files,
        atlas,
    });
    Ok(())
}

/// The cache numbers of every step together.
fn sum_stats(notes: &[StepNote]) -> Option<Stats> {
    let mut out: Option<Stats> = None;
    for s in notes.iter().filter_map(|n| n.cache.as_ref()) {
        let o = out.get_or_insert_with(Stats::default);
        o.hits += s.hits;
        o.parsed += s.parsed;
        o.stored += s.stored;
        o.not_stored += s.not_stored;
        o.obsolete_entries += s.obsolete_entries;
    }
    out
}

/// The report as lines for people: the last snapshot's, the snapshots and how each commit got its
/// compile commands.
pub fn text(h: &HistoryBuilt) -> String {
    let mut s = crate::text(&h.built);
    let count = |c: Commands| h.steps.iter().filter(|n| n.commands == c).count();
    let ways: Vec<String> = [
        Commands::Configured,
        Commands::ConfigureKept,
        Commands::Tracked,
        Commands::Reused,
    ]
    .into_iter()
    .filter(|c| count(*c) > 0)
    .map(|c| format!("{} {}", c.label(), count(c)))
    .collect();
    match h.commits_total {
        Some(total) => s.push_str(&format!(
            "이어 붙인 커밋 {} (데이터의 커밋 {total}). 위 수치는 마지막 스냅샷, 캐시는 모든 커밋의 합\n",
            h.snapshots
        )),
        None => s.push_str(&format!(
            "스냅샷 {} (기준 커밋 + 커밋 {}). 위 수치는 마지막 스냅샷, 캐시는 모든 커밋의 합\n",
            h.snapshots,
            h.snapshots.saturating_sub(1)
        )),
    }
    s.push_str(&format!("컴파일 명령: {}\n", ways.join(", ")));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_steps_cache_numbers_are_added_up() {
        let note = |cache| StepNote {
            sha: String::new(),
            commands: Commands::Tracked,
            cache,
            seconds: 0.0,
        };
        let stats = |hits, obsolete_entries| {
            Some(Stats {
                hits,
                obsolete_entries,
                ..Stats::default()
            })
        };
        let notes = [note(stats(1, 3)), note(None), note(stats(2, 4))];
        assert_eq!(sum_stats(&notes), stats(3, 7));
        assert_eq!(sum_stats(&[note(None)]), None);
    }

    #[test]
    fn cmake_inputs() {
        assert!(cmake_input("CMakeLists.txt"));
        assert!(cmake_input("src/CMakeLists.txt"));
        assert!(cmake_input("cmake/leveldbConfig.cmake.in"));
        assert!(cmake_input("port/port_config.h.in"));
        assert!(cmake_input("cmake/Flags.cmake"));
        assert!(!cmake_input("src/main.cc"));
        assert!(!cmake_input("README.md"));
    }

    /// `entry` moved from `/repo` to `/WT`, where git tracks files in `tracked`.
    fn moved(entry: serde_json::Value, tracked: &[&str]) -> serde_json::Value {
        let tracked = tracked.iter().map(|d| folded(d)).collect();
        let mut entries = [entry];
        remap_entries(&mut entries, "/repo", "/WT", &tracked);
        let [entry] = entries;
        entry
    }

    #[test]
    fn paths_move_whole_and_a_command_moves_as_its_arguments() {
        let args = [
            "/repo/tools/c++",
            "-I/repo/include",
            "-I/repo2/include",
            "-I",
            "/repo/src",
            "-isystem-after/repo/sys",
            "-I../repo/x",
            "-I/other/repo/x",
            "-DDATA=\"/repo/data\"",
            "-DROOT=\"/repo\"",
            "--sysroot=/repo/sdk",
            "@/repo/flags.rsp",
            "/repo/src/a.cc",
        ];
        let want = serde_json::json!({
            "directory": "/WT/src",
            "file": "/WT/src/a.cc",
            "arguments": [
                "/WT/tools/c++", "-I/WT/include", "-I/repo2/include", "-I", "/WT/src",
                "-isystem-after/WT/sys", "-I../repo/x", "-I/other/repo/x",
                "-DDATA=\"/WT/data\"", "-DROOT=\"/WT\"", "--sysroot=/WT/sdk",
                "@/WT/flags.rsp", "/WT/src/a.cc",
            ],
        });
        let command = args.map(|a| a.replace('"', "\\\"")).join(" ");
        for (key, value) in [
            ("arguments", serde_json::json!(args)),
            ("command", serde_json::json!(command)),
        ] {
            let mut entry = serde_json::json!({"directory": "/repo/src", "file": "/repo/src/a.cc"});
            entry[key] = value;
            assert_eq!(moved(entry, &["src"]), want, "{key}");
        }
    }

    #[test]
    fn only_an_untracked_command_folder_stays() {
        let base = std::env::temp_dir().join(format!("atlas-untracked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("repo");
        let wt = base.join("wt");
        std::fs::create_dir_all(root.join("build")).expect("build");
        std::fs::create_dir_all(wt.join("legacy")).expect("legacy");
        let root_s = root.to_string_lossy().replace('\\', "/");
        let wt_s = wt.to_string_lossy().replace('\\', "/");
        let tracked: HashSet<String> = ["src"].into_iter().map(String::from).collect();
        let mut entries = vec![
            serde_json::json!({
                "directory": format!("{root_s}/build"),
                "file": "../src/a.c",
                "output": "a.o",
                "arguments": [
                    "cc",
                    format!("-I{root_s}/build/gen"),
                    "-Igen",
                    "-I../include",
                    "-I",
                    "../inc2",
                    "--sysroot=../sdk",
                    "--sysroot=../../../outside-sdk",
                    "-resource-dir=../res",
                    "-resource-dir=../../../outside-res",
                    "-c",
                    "../src/a.c",
                ]
            }),
            // A folder deleted in HEAD (absent under root, present in wt) must move to wt.
            serde_json::json!({
                "directory": format!("{root_s}/legacy"),
                "file": format!("{root_s}/legacy/old.c"),
                "arguments": ["cc", "-c", format!("{root_s}/legacy/old.c")]
            }),
        ];
        remap_entries(&mut entries, &root_s, &wt_s, &tracked);
        assert_eq!(entries[0]["directory"], format!("{root_s}/build"));
        assert_eq!(entries[0]["file"], format!("{wt_s}/src/a.c"));
        assert_eq!(entries[0]["output"], "a.o");
        assert_eq!(
            entries[0]["arguments"],
            serde_json::json!([
                "cc",
                format!("-I{root_s}/build/gen"),
                "-Igen",
                format!("-I{wt_s}/include"),
                "-I",
                format!("{wt_s}/inc2"),
                format!("--sysroot={wt_s}/sdk"),
                "--sysroot=../../../outside-sdk",
                format!("-resource-dir={wt_s}/res"),
                "-resource-dir=../../../outside-res",
                "-c",
                format!("{wt_s}/src/a.c"),
            ])
        );
        assert_eq!(entries[1]["directory"], format!("{wt_s}/legacy"));
        assert_eq!(entries[1]["file"], format!("{wt_s}/legacy/old.c"));
        #[cfg(unix)]
        {
            // External symlink (`../link/../include` -> `sdk/include`) stays intact;
            // internal symlink (`../inlink/../include` -> `repo/vendor/include`) moves to `wt`.
            let sdk = base.join("sdk/sub");
            std::fs::create_dir_all(&sdk).expect("sdk");
            std::os::unix::fs::symlink(&sdk, root.join("link")).expect("ext symlink");
            let vendor_sub = root.join("vendor/sub");
            std::fs::create_dir_all(&vendor_sub).expect("vendor");
            std::os::unix::fs::symlink(&vendor_sub, root.join("inlink")).expect("int symlink");
            let mut linked = vec![serde_json::json!({
                "directory": format!("{root_s}/build"),
                "file": format!("{root_s}/src/a.c"),
                "arguments": [
                    "cc",
                    "-I../link/../include",
                    "-I../inlink/../include",
                    "-c",
                    "../src/a.c"
                ]
            })];
            remap_entries(&mut linked, &root_s, &wt_s, &tracked);
            assert_eq!(linked[0]["arguments"][1], "-I../link/../include");
            assert_eq!(
                linked[0]["arguments"][2],
                format!("-I{wt_s}/vendor/include")
            );
        }
        std::fs::remove_dir_all(&base).expect("rm");

        // Unrelated sibling prefix and repo root itself still behave properly.
        let entry = |dir: &str| serde_json::json!({"directory": dir, "file": "/repo/src/a.c", "arguments": ["cc", "-I/repo/src"]});
        assert_eq!(
            moved(entry("/repo2/build"), &[])["directory"],
            "/repo2/build"
        );
        assert_eq!(moved(entry("/repo"), &[])["directory"], "/WT");
    }

    /// A folder the older commit lacks is a source folder all the same when git tracks it now: its
    /// commands move, and do not mix the checkout's files into the older commit.
    #[test]
    fn a_folder_tracked_since_a_later_commit_moves() {
        let root = std::env::temp_dir().join(format!("atlas-tracked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["src/새 폴더", "build"] {
            std::fs::create_dir_all(root.join(dir)).expect("dir");
            std::fs::write(root.join(dir).join("a.c"), "int a;\n").expect("write");
        }
        git(&root, &["init", "--quiet"]).expect("init");
        git(&root, &["add", "src"]).expect("add");
        let tracked = tracked_dirs(&root).expect("tracked");
        assert_eq!(tracked, ["src", "src/새 폴더"].map(String::from).into());
        let text = root.to_string_lossy().into_owned();
        let at = |dir: &str| format!("{}/{dir}", text.replace('\\', "/"));
        let mut entries = ["src/새 폴더", "build"].map(|d| serde_json::json!({"directory": at(d)}));
        remap_entries(&mut entries, &text, "/WT", &tracked);
        assert_eq!(entries[0]["directory"], "/WT/src/새 폴더");
        assert_eq!(entries[1]["directory"].as_str(), Some(&*at("build")));
        std::fs::remove_dir_all(&root).expect("rm");
    }

    #[test]
    fn cpp_worktree_names_preserve_stable_and_pid_suffix() {
        let repo = Path::new(".");
        let (stable, mine) = worktree_names(repo).expect("names");
        let (stable_again, mine_again) = worktree_names(repo).expect("names again");
        assert_eq!(stable, stable_again);
        assert_eq!(mine, mine_again);
        assert!(stable.starts_with("repo-atlas-wt-"), "{stable}");
        assert!(stable.ends_with("-cpp"), "{stable}");
        assert_eq!(stable.len(), "repo-atlas-wt-".len() + 16 + "-cpp".len());
        assert_eq!(mine, format!("repo-atlas-wt-{}-cpp", std::process::id()));
    }
}
