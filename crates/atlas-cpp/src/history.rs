//! C/C++ history (C3-1): one snapshot per commit, turned into the deltas of docs/DATA-SCHEMA.md
//! 6장 the way the Rust extractor does (`atlas_extract::history`).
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
use crate::{BuildReport, Built, Extra, Options, compdb};
use anyhow::{Context, bail};
use atlas_extract::history::{self, Step};
use atlas_model::schema::{Atlas, BaseCommit, FileChange};
use sha2::{Digest, Sha256};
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

/// Runs git in `dir` without the repository's hooks (the history worktree is not the user's
/// checkout; see atlas-cli build.rs).
fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = std::process::Command::new("git")
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(args)
        .current_dir(dir)
        .output()
        .context("git 실행 실패")?;
    if !out.status.success() {
        bail!(
            "git {} 실패: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn rev_parse(dir: &Path, rev: &str) -> anyhow::Result<String> {
    Ok(git(
        dir,
        &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
    )?
    .trim()
    .to_string())
}

fn is_ancestor(dir: &Path, a: &str, b: &str) -> anyhow::Result<bool> {
    let st = std::process::Command::new("git")
        .args(["merge-base", "--is-ancestor", a, b])
        .current_dir(dir)
        .status()
        .context("git 실행 실패")?;
    match st.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => bail!("git merge-base --is-ancestor {a} {b} 실패 ({st})"),
    }
}

fn first_parent(dir: &Path, from: &str, to: &str) -> anyhow::Result<Vec<String>> {
    Ok(git(
        dir,
        &[
            "rev-list",
            "--first-parent",
            "--reverse",
            &format!("{from}..{to}"),
        ],
    )?
    .lines()
    .map(str::to_string)
    .collect())
}

fn path_hash(p: &Path) -> anyhow::Result<u64> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::path::absolute(p)?.hash(&mut h);
    Ok(h.finish())
}

/// Removes the worktree when dropped, also on errors.
struct Worktree<'a> {
    repo: &'a Path,
    path: PathBuf,
}

impl<'a> Worktree<'a> {
    /// A detached worktree of `repo` at `rev`, at a path that is the same each run (from the
    /// repository's path); a path still there (another run, or one that was killed) gives a path
    /// of this process instead, with a number when that one is taken too (another thread).
    fn add(repo: &'a Path, rev: &str) -> anyhow::Result<Self> {
        let _ = git(repo, &["worktree", "prune"]);
        let tmp = std::env::temp_dir();
        let stable = format!("repo-atlas-wt-{:016x}-cpp", path_hash(repo)?);
        let mine = format!("repo-atlas-wt-{}-cpp", std::process::id());
        add_worktree(repo, &tmp, &stable, &mine, rev).map(|path| Self { repo, path })
    }
}

impl Drop for Worktree<'_> {
    fn drop(&mut self) {
        let p = self.path.to_string_lossy().into_owned();
        let _ = git(self.repo, &["worktree", "remove", "--force", &p]);
    }
}

/// Makes a detached worktree of `repo` at `rev` in `tmp`: at `stable`, else at `mine`, else at
/// `mine` with a number. A path is taken by creating its folder (`create_dir`, which fails when
/// the folder is there), not by looking whether it is there: of two runs that want the same path
/// at the same moment only one gets it, and the other goes on to the next, so neither checks out
/// into or removes the other's worktree. A second failing `git worktree add` gives up, as before.
fn add_worktree(
    repo: &Path,
    tmp: &Path,
    stable: &str,
    mine: &str,
    rev: &str,
) -> anyhow::Result<PathBuf> {
    let names = std::iter::once(stable.to_string())
        .chain(std::iter::once(mine.to_string()))
        .chain((2..100).map(|n| format!("{mine}-{n}")));
    let mut last = None;
    let mut failed = 0;
    for name in names {
        let path = tmp.join(name);
        match std::fs::create_dir(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                last = Some(anyhow::Error::new(e));
                break;
            }
        }
        // git takes an empty folder that is already there
        let p = path.to_string_lossy().into_owned();
        match git(repo, &["worktree", "add", "--detach", "--quiet", &p, rev]) {
            Ok(_) => return Ok(path),
            Err(e) => {
                let _ = std::fs::remove_dir(&path);
                last = Some(e);
                failed += 1;
                if failed == 2 {
                    break;
                }
            }
        }
    }
    match last {
        Some(e) => bail!("임시 worktree를 만들지 못함 ({}): {e}", tmp.display()),
        None => bail!("임시 worktree를 만들지 못함 ({})", tmp.display()),
    }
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
/// content of the files [`cmake_input`] names. Equal digests give the same compile commands.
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
            return Ok((cc, Some(build), Commands::Configured));
        }
        if let Some(f) = &self.found {
            return Ok((self.mapped(f, wt)?, None, Commands::Reused));
        }
        bail!(
            "{}에 compile_commands.json도 CMakeLists.txt도 없음. CMake가 아니면 bear -- make 같은 도구로 컴파일 명령을 만들고 --compile-commands로 줄 것",
            self.root.display()
        )
    }

    /// `file` with the repository folder's paths moved into the worktree `wt`, written next to
    /// the worktree; entries of files the commit does not have are left out. Paths under a
    /// command's own folder inside the repository (an untracked build folder) stay where they
    /// are.
    fn mapped(&self, file: &Path, wt: &Path) -> anyhow::Result<PathBuf> {
        let text = std::fs::read_to_string(file)
            .with_context(|| format!("{} 읽기 실패", file.display()))?;
        let mut entries: Vec<serde_json::Value> = serde_json::from_str(&text)
            .with_context(|| format!("{} 형식 오류 (JSON compilation database)", file.display()))?;
        let root = self.root.to_string_lossy().into_owned();
        let wt_s = wt.to_string_lossy().into_owned();
        let mut keep: Vec<String> = entries
            .iter()
            .filter_map(|e| e["directory"].as_str())
            .filter(|d| d.starts_with(&root) && d.len() > root.len())
            .map(str::to_string)
            .collect();
        keep.sort();
        keep.dedup();
        let map = |s: &str| -> String {
            let mut out = String::with_capacity(s.len());
            let mut rest = s;
            while let Some(i) = rest.find(&root) {
                out.push_str(&rest[..i]);
                let tail = &rest[i..];
                if keep.iter().any(|k| tail.starts_with(k.as_str())) {
                    out.push_str(&root);
                } else {
                    out.push_str(&wt_s);
                }
                rest = &tail[root.len()..];
            }
            out.push_str(rest);
            out
        };
        for e in entries.iter_mut() {
            for k in ["directory", "file", "command", "output"] {
                if let Some(s) = e[k].as_str() {
                    e[k] = map(s).into();
                }
            }
            if let Some(list) = e.get_mut("arguments").and_then(|a| a.as_array_mut()) {
                for a in list.iter_mut() {
                    if let Some(s) = a.as_str() {
                        *a = map(s).into();
                    }
                }
            }
        }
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
    let o = &h.options;
    let root = std::fs::canonicalize(&o.dir)
        .with_context(|| format!("{} 폴더가 없음", o.dir.display()))?;
    let (prev, shas, data) = match &h.range {
        Range::Commits(r) => {
            let Some((from, to)) = r.split_once("..") else {
                bail!("--commits는 A..B 형식")
            };
            let base = rev_parse(&root, from)?;
            let mut shas = vec![base.clone()];
            shas.extend(first_parent(&root, &base, to)?);
            (None, shas, None)
        }
        Range::Last(n) => {
            let base = rev_parse(&root, &format!("HEAD~{n}"))?;
            let mut shas = vec![base.clone()];
            shas.extend(first_parent(&root, &base, "HEAD")?);
            (None, shas, None)
        }
        Range::Append { data, to } => {
            let Some(last) = data.commits().last().map(|c| c.sha.clone()) else {
                bail!(
                    "기존 데이터에 커밋 히스토리가 없어 이어 붙일 곳을 모름. 처음 한 번은 --commits A..B 또는 --last N으로 만들 것"
                );
            };
            let end_rev = to.as_deref().unwrap_or("HEAD");
            let last_full = rev_parse(&root, &last).with_context(|| {
                format!("기존 데이터의 마지막 커밋 {last}을 저장소에서 찾지 못함")
            })?;
            let end = rev_parse(&root, end_rev)?;
            if last_full == end {
                return Ok(Outcome::UpToDate { last });
            }
            if !is_ancestor(&root, &last_full, &end)? {
                bail!(
                    "기존 데이터의 마지막 커밋 {last}이 {end_rev}({})의 조상이 아님. 히스토리를 다시 썼거나(rebase, force push) 다른 브랜치임. --commits로 처음부터 다시 만들 것",
                    &end[..last.len().min(end.len())]
                );
            }
            let list = first_parent(&root, &last_full, &end)?;
            let joined = match list.first() {
                Some(first) => {
                    git(&root, &["rev-parse", &format!("{first}^1")])?.trim() == last_full
                }
                None => false,
            };
            if !joined {
                bail!(
                    "기존 데이터의 마지막 커밋 {last}이 {end_rev}의 first-parent 줄기에 없음(머지된 옆 브랜치의 커밋). --commits로 처음부터 다시 만들 것"
                );
            }
            (Some(last_full), list, Some(data))
        }
    };
    let cpp = o.config.cpp.clone().unwrap_or_default();
    let given = o
        .compile_commands
        .clone()
        .or_else(|| cpp.compile_commands.as_ref().map(PathBuf::from));
    let plan = Plan {
        found: if given.is_none() {
            compdb::find(&root, None)?
        } else {
            None
        },
        given,
        root: root.clone(),
        cmake_args: cpp.cmake_args.clone(),
    };

    let total = shas.len();
    let wt = Worktree::add(&root, &shas[0])?;
    // the repository folder may be a folder inside the git repository
    let prefix = git(&root, &["rev-parse", "--show-prefix"])?
        .trim()
        .to_string();
    let checkout = wt.path.join(&prefix);
    let mut snapshots: Vec<(BaseCommit, Atlas)> = Vec::with_capacity(total);
    let mut report = BuildReport::default();
    let mut times = Vec::new();
    let mut notes = Vec::with_capacity(total);
    for (i, sha) in shas.iter().enumerate() {
        let t = Instant::now();
        if i > 0 {
            git(&wt.path, &["checkout", "--quiet", "--detach", sha])?;
        }
        let commit = atlas_extract::git::commit(&root, sha)?;
        let tc = Instant::now();
        let (cc, cmake_build, how) = plan
            .commands(&checkout)
            .with_context(|| format!("커밋 {sha}의 컴파일 명령"))?;
        times.push(("컴파일 명령 찾기와 configure", tc.elapsed().as_secs_f64()));
        let step = Options {
            dir: checkout.clone(),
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
                cache: h.cache,
                cmake_build,
            },
        )
        .with_context(|| format!("커밋 {sha}"))?;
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
        notes.push(StepNote {
            sha: commit.sha.clone(),
            commands: how,
            cache: stats,
            seconds,
        });
        times.extend(b.times);
        report = b.report;
        snapshots.push((commit, b.atlas));
    }
    drop(wt);

    let mut steps: Vec<Step> = Vec::with_capacity(total);
    let mut first: Option<Atlas> = None;
    for (i, (commit, atlas)) in snapshots.into_iter().enumerate() {
        let before = if i > 0 {
            Some(shas[i - 1].as_str())
        } else {
            prev.as_deref()
        };
        let files: Option<Vec<FileChange>> = match before {
            Some(p) => Some(history::numstat(&git(
                &root,
                &["diff", "--numstat", "--no-renames", p, &shas[i]],
            )?)),
            None => None,
        };
        match files {
            None => first = Some(atlas),
            Some(files) => steps.push(Step {
                commit,
                files,
                atlas,
            }),
        }
    }
    let (atlas, commits_total) = match data {
        Some(d) => {
            let prev = history::last_snapshot(d);
            let a = history::extend((**d).clone(), prev, steps);
            let n = a.commits().len();
            (a, Some(n))
        }
        None => (
            history::assemble(first.context("기준 스냅샷")?, steps),
            None,
        ),
    };
    report.cache = sum_stats(&notes);
    Ok(Outcome::Built(Box::new(HistoryBuilt {
        built: Built {
            atlas,
            report,
            times: summed(times),
        },
        snapshots: total,
        commits_total,
        steps: notes,
    })))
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
    fn cmake_inputs() {
        assert!(cmake_input("CMakeLists.txt"));
        assert!(cmake_input("src/CMakeLists.txt"));
        assert!(cmake_input("cmake/leveldbConfig.cmake.in"));
        assert!(cmake_input("port/port_config.h.in"));
        assert!(cmake_input("cmake/Flags.cmake"));
        assert!(!cmake_input("src/main.cc"));
        assert!(!cmake_input("README.md"));
    }
}
