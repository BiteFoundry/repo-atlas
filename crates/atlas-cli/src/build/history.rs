use super::*;

use atlas_common::git::{first_parent, is_ancestor, rev_parse, run as git};
use atlas_common::history::{self, Step};

/// Candidate worktree folder names (`stable`, `fallback`) for Rust history job `job`. `stable` is
/// the same each run (from the repository's path and the job), so the build scripts and proc macros
/// cargo builds there for rust-analyzer are found again in the shared target folder next time. When
/// another run holds `stable`, `fallback` scopes the path to this process instead.
pub(super) fn worktree_names(repo: &Path, job: usize) -> std::io::Result<(String, String)> {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::path::absolute(repo)?.hash(&mut h);
    let stable = format!("repo-atlas-wt-{:016x}-{job}", h.finish());
    let mine = format!("repo-atlas-wt-{}-{job}", std::process::id());
    Ok((stable, mine))
}

/// The target folder of the checkout at `dir` (`cargo metadata`), for the history worktrees: the
/// dependencies' build scripts and proc macros are then built once, not once per worktree. `None`
/// when `CARGO_TARGET_DIR` is set (cargo already uses one folder) or cargo does not say.
fn shared_target_dir(dir: &Path) -> Option<PathBuf> {
    if std::env::var_os("CARGO_TARGET_DIR").is_some() {
        return None;
    }
    let out = std::process::Command::new("cargo")
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .current_dir(dir)
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    v.get("target_directory")?.as_str().map(PathBuf::from)
}

/// One extracted commit; `files` is what changed since the commit before it, none for the base.
struct Extracted {
    commit: BaseCommit,
    files: Option<Vec<FileChange>>,
    atlas: Atlas,
}

/// What one history job extracted: the snapshots of its commits in order, the last one's report,
/// the rust-analyzer command used, and the step times.
type Chunk = (
    Vec<(BaseCommit, Atlas)>,
    BuildReport,
    Option<String>,
    Vec<(&'static str, f64)>,
);

/// Extracts `shas` (numbers `first`.. of `total`) one after another in worktree `job`.
fn walk_chunk(
    o: &Options,
    config: &Config,
    job: usize,
    shas: &[String],
    (first, total): (usize, usize),
    target_dir: Option<&Path>,
) -> anyhow::Result<Chunk> {
    let start = shas.first().context("색인할 커밋이 없음")?;
    // a workspace in a subfolder of its repository (a monorepo): the worktree holds the whole
    // repository and the workspace is at the same place in it
    let prefix = git(&o.dir, &["rev-parse", "--show-prefix"])?;
    let (stable, mine) = worktree_names(&o.dir, job)?;
    let wt = atlas_common::git::Worktree::add(&o.dir, &stable, &mine, start)?;
    let dir = match prefix.trim() {
        "" => wt.path().to_path_buf(),
        p => wt.path().join(p),
    };
    let mut out = Vec::with_capacity(shas.len());
    let mut report = BuildReport::default();
    let mut used_ra: Option<String> = None;
    let mut times = Vec::new();
    for (i, sha) in shas.iter().enumerate() {
        let t = Instant::now();
        if i > 0 {
            git(wt.path(), &["checkout", "--quiet", "--detach", sha])?;
        }
        let commit = atlas_common::git::commit(&o.dir, sha)?;
        let (atlas, r, ra) = Snapshot {
            dir: &dir,
            o,
            config,
            ra_override: used_ra.as_deref(),
            target_dir,
            allow_overlap: shas.len() == total && !single_job_requested(),
        }
        .extract(None, commit.clone(), &mut times)
        .with_context(|| format!("커밋 {sha}"))?;
        if ra.is_some() {
            used_ra = ra;
        }
        eprintln!(
            "[{}/{total}] {} {:.1}초  {}",
            first + i + 1,
            commit.sha,
            t.elapsed().as_secs_f64(),
            commit.title.as_deref().unwrap_or("")
        );
        report = r;
        out.push((commit, atlas));
    }
    Ok((out, report, used_ra, times))
}

/// Checks out each of `shas` in a temporary worktree and extracts it. `prev` is the commit before
/// the first one; without it the first is the base snapshot and has no changed files. With
/// `o.jobs` above 1 the commits are split into that many runs of consecutive commits, each in its
/// own worktree and thread; every snapshot is extracted on its own, so the result is the same.
fn walk(
    o: &Options,
    config: &Config,
    prev: Option<&str>,
    shas: &[String],
    times: &mut Vec<(&'static str, f64)>,
) -> anyhow::Result<(Vec<Extracted>, BuildReport, Option<String>)> {
    if shas.is_empty() {
        bail!("색인할 커밋이 없음");
    }
    let total = shas.len();
    let target = shared_target_dir(&o.dir);
    // as even as can be: 5 commits in 3 jobs are 2, 2, 1
    let jobs = o.jobs.clamp(1, total);
    let mut ranges = Vec::with_capacity(jobs);
    let mut at = 0;
    for job in 0..jobs {
        let n = total / jobs + usize::from(job < total % jobs);
        ranges.push(at..at + n);
        at += n;
    }
    let chunks: Vec<anyhow::Result<Chunk>> = std::thread::scope(|s| {
        let running: Vec<_> = ranges
            .into_iter()
            .enumerate()
            .map(|(job, r)| {
                let target = target.as_deref();
                let first = r.start;
                let list = &shas[r];
                s.spawn(move || walk_chunk(o, config, job, list, (first, total), target))
            })
            .collect();
        running
            .into_iter()
            .map(|h| h.join().expect("history job"))
            .collect()
    });
    let mut out = Vec::with_capacity(total);
    let mut report = BuildReport::default();
    let mut used_ra = None;
    for chunk in chunks {
        let (list, r, ra, t) = chunk?;
        times.extend(t);
        report = r;
        if ra.is_some() {
            used_ra = ra;
        }
        for (commit, atlas) in list {
            let i = out.len();
            let before = if i > 0 {
                Some(shas[i - 1].as_str())
            } else {
                prev
            };
            // --relative: only the workspace's files, by paths from its folder (the same as
            // without it when the workspace is the repository's root)
            let files = match before {
                Some(p) => Some(history::numstat(&git(
                    &o.dir,
                    &[
                        "diff",
                        "--numstat",
                        "--no-renames",
                        "--relative",
                        p,
                        &shas[i],
                    ],
                )?)),
                None => None,
            };
            out.push(Extracted {
                commit,
                files,
                atlas,
            });
        }
    }
    Ok((out, report, used_ra))
}

fn steps(list: impl IntoIterator<Item = Extracted>) -> Vec<Step> {
    list.into_iter()
        .map(|e| Step {
            commit: e.commit,
            files: e.files.unwrap_or_default(),
            atlas: e.atlas,
        })
        .collect()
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

/// The commits of the range `A..B`, A first.
pub(super) fn range_commits(o: &Options, range: &str) -> anyhow::Result<Vec<String>> {
    if o.scip.is_some() {
        bail!("--scip은 스냅샷 하나에만 쓸 수 있음. 히스토리는 커밋마다 다시 색인함");
    }
    let Some((from, to)) = range.split_once("..") else {
        bail!("--commits는 A..B 형식")
    };
    let base = rev_parse(&o.dir, from)?;
    let list = first_parent(&o.dir, &base, to)?;
    let mut shas = vec![base];
    shas.extend(list);
    Ok(shas)
}

pub(super) fn build_range(
    o: &Options,
    config: &Config,
    features: Features,
    shas: &[String],
) -> anyhow::Result<Outcome> {
    let mut times = Vec::new();
    let (mut list, report, rust_analyzer) = walk(o, config, None, shas, &mut times)?;
    let rest = list.split_off(1);
    let first = list.pop().expect("base snapshot");
    let mut atlas = history::assemble(first.atlas, steps(rest));
    atlas.index = features.settings();
    Ok(Outcome::Built(Box::new(Built {
        atlas,
        report,
        rust_analyzer,
        snapshots: shas.len(),
        commits_total: None,
        times: summed(times),
    })))
}

/// The data of `--append` and what it lacks.
pub(super) enum Append {
    UpToDate {
        last: String,
    },
    Extend {
        data: Box<Atlas>,
        /// the full id of the data's last commit
        last: String,
        /// the first-parent commits after it
        shas: Vec<String>,
        /// what reading the data took
        seconds: f64,
    },
}

impl Append {
    pub(super) fn read(o: &Options, config: &Config, path: &Path) -> anyhow::Result<Self> {
        let t = Instant::now();
        let (value, data) = read_existing(path)?;
        // every snapshot of one data is indexed the same way
        let stored = Features::from_settings(data.index.as_ref());
        let now = Features::of(config);
        if stored != now {
            bail!(
                "{}: 기존 데이터는 {}로 색인했고 이번 설정은 {}. 같은 feature 옵션(또는 atlas.toml의 [index])으로 이어 붙이거나 --commits로 처음부터 다시 만들 것",
                path.display(),
                stored.args(),
                now.args()
            );
        }
        let Some(last) = data.commits().last().map(|c| c.sha.clone()) else {
            bail!(
                "{}에 커밋 히스토리가 없어 이어 붙일 곳을 모름. 처음 한 번은 --commits A..B 또는 --last N으로 만들 것",
                path.display()
            );
        };
        let end_rev = o.to.as_deref().unwrap_or("HEAD");
        let last_full = rev_parse(&o.dir, &last)
            .with_context(|| format!("기존 데이터의 마지막 커밋 {last}을 저장소에서 찾지 못함"))?;
        let end = rev_parse(&o.dir, end_rev)?;
        if last_full == end {
            return Ok(Self::UpToDate { last });
        }
        let shas = append_commits(&o.dir, &last, &last_full, end_rev, &end)?;
        validate_existing(path, &value)?;
        Ok(Self::Extend {
            data: Box::new(data),
            last: last_full,
            shas,
            seconds: t.elapsed().as_secs_f64(),
        })
    }
}

/// `--append`: the existing data plus the first-parent commits after its last commit, up to
/// `--to` (HEAD). The same data as building the whole range with `--commits`.
pub(super) fn append(o: &Options, config: &Config, found: Append) -> anyhow::Result<Outcome> {
    let (data, last_full, list, seconds) = match found {
        Append::UpToDate { last } => return Ok(Outcome::UpToDate { last }),
        Append::Extend {
            data,
            last,
            shas,
            seconds,
        } => (*data, last, shas, seconds),
    };
    let mut times = vec![("기존 데이터 읽기", seconds)];
    let prev = history::last_snapshot(&data);
    let (atlas, added, report, rust_analyzer) = if history::needs_legacy_test_upgrade(&data) {
        let mut shas = Vec::with_capacity(list.len() + 1);
        shas.push(last_full.clone());
        shas.extend(list);
        let (mut extracted, report, rust_analyzer) = walk(o, config, None, &shas, &mut times)?;
        let rest = extracted.split_off(1);
        let tip = extracted.pop().expect("legacy tip snapshot");
        let added = rest.len();
        let atlas =
            history::extend_with_tip_tests(data, prev, tip.atlas.tests.as_deref(), steps(rest));
        (atlas, added, report, rust_analyzer)
    } else {
        let (list, report, rust_analyzer) = walk(o, config, Some(&last_full), &list, &mut times)?;
        let added = list.len();
        let atlas = history::extend(data, prev, steps(list));
        (atlas, added, report, rust_analyzer)
    };
    Ok(Outcome::Built(Box::new(Built {
        commits_total: Some(atlas.commits().len()),
        atlas,
        report,
        rust_analyzer,
        snapshots: added,
        times: summed(times),
    })))
}

fn append_commits(
    dir: &Path,
    last: &str,
    last_full: &str,
    end_rev: &str,
    end: &str,
) -> anyhow::Result<Vec<String>> {
    if !is_ancestor(dir, last_full, end)? {
        bail!(
            "기존 데이터의 마지막 커밋 {last}이 {end_rev}({})의 조상이 아님. 히스토리를 다시 썼거나(rebase, force push) 다른 브랜치임. --commits로 처음부터 다시 만들 것",
            &end[..last.len().min(end.len())]
        );
    }
    let list = first_parent(dir, last_full, end)?;
    // an ancestor reached only through a merged branch: the first-parent line skips it
    let joined = match list.first() {
        Some(first) => git(dir, &["rev-parse", &format!("{first}^1")])?.trim() == last_full,
        None => false,
    };
    if !joined {
        bail!(
            "기존 데이터의 마지막 커밋 {last}이 {end_rev}의 first-parent 줄기에 없음(머지된 옆 브랜치의 커밋). --commits로 처음부터 다시 만들 것"
        );
    }
    Ok(list)
}

fn read_existing(path: &Path) -> anyhow::Result<(serde_json::Value, Atlas)> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("{} 읽기 실패", path.display()))?;
    let value: serde_json::Value = serde_json::from_str(&text)
        .with_context(|| format!("{} JSON 형식 오류", path.display()))?;
    drop(text);
    // the git checks come first: a CI run with nothing new does not wait for the whole check
    let data = <Atlas as serde::Deserialize>::deserialize(&value).with_context(|| {
        format!(
            "{}: 기존 데이터 읽기 실패. repo-atlas validate로 확인하세요",
            path.display()
        )
    })?;
    Ok((value, data))
}

fn validate_existing(path: &Path, value: &serde_json::Value) -> anyhow::Result<()> {
    let checked = atlas_model::validate(value);
    if !checked.ok() {
        let codes: Vec<String> = checked
            .errors
            .iter()
            .take(3)
            .map(|e| e.code.to_string())
            .collect();
        bail!(
            "{}: 기존 데이터 검사 오류 {}건 ({}). repo-atlas validate로 확인하세요",
            path.display(),
            checked.errors.len(),
            codes.join(", ")
        );
    }
    Ok(())
}
