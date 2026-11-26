//! `repo-atlas build`: a Rust workspace → atlas data, through `rust-analyzer scip`.
use anyhow::{Context, bail};
use atlas_extract::config::Config;
use atlas_extract::history::{self, Step};
use atlas_extract::{BuildReport, Input, index::Index, workspace::Workspace};
use atlas_model::schema::{Atlas, BaseCommit, FileChange, Repo};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

pub struct Options {
    pub dir: PathBuf,
    pub scip: Option<PathBuf>,
    pub name: Option<String>,
    pub rust_analyzer: String,
    /// atlas.toml; by default the one in `dir` if there is one
    pub config: Option<PathBuf>,
    /// `A..B`: snapshot A, then each first-parent commit up to B
    pub commits: Option<String>,
    /// the last N first-parent commits (`HEAD~N..HEAD`)
    pub last: Option<usize>,
    /// existing data with history: the first-parent commits after its last one are added
    pub append: Option<PathBuf>,
    /// with `append`: the last commit to add (HEAD by default)
    pub to: Option<String>,
    /// history: how many commits are indexed at the same time, each in its own worktree
    pub jobs: usize,
}

pub enum Outcome {
    Built(Box<Built>),
    /// `--append` found no commit after the data's last one
    UpToDate {
        last: String,
    },
}

pub struct Built {
    pub atlas: Atlas,
    /// the last snapshot's report
    pub report: BuildReport,
    /// snapshots extracted (1 without history)
    pub snapshots: usize,
    /// with `--append`: the data's commits after it (snapshots is the commits added)
    pub commits_total: Option<usize>,
    /// (step, seconds)
    pub times: Vec<(&'static str, f64)>,
}

/// `ra` is a program and its leading arguments, split on spaces (`rustup run 1.99.1 rust-analyzer`).
/// `target_dir`: where cargo builds the build scripts and proc macros rust-analyzer needs (the
/// checkout's own `target/` when `None`).
fn index_with_rust_analyzer(
    dir: &Path,
    ra: &str,
    target_dir: Option<&Path>,
) -> anyhow::Result<Vec<u8>> {
    static RUNS: AtomicUsize = AtomicUsize::new(0);
    let out_file = std::env::temp_dir().join(format!(
        "repo-atlas-{}-{}.scip",
        std::process::id(),
        RUNS.fetch_add(1, Ordering::Relaxed)
    ));
    let mut words = ra.split_whitespace();
    let program = words.next().context("--rust-analyzer가 비어 있음")?;
    let hint = "대상 저장소의 툴체인에 rust-analyzer가 없으면 rustup component add rust-analyzer, 또는 --rust-analyzer \"rustup run <툴체인> rust-analyzer\"";
    let mut command = std::process::Command::new(program);
    if let Some(t) = target_dir {
        command.env("CARGO_TARGET_DIR", t);
    }
    let status = command
        .args(words)
        .args(["scip", "."])
        .arg("--output")
        .arg(&out_file)
        .current_dir(dir)
        .stdout(std::process::Stdio::null())
        .output()
        .with_context(|| format!("{ra} 실행 실패. {hint}"))?;
    if !status.status.success() {
        // rust-analyzer logs a lot; the end says what went wrong
        let log = String::from_utf8_lossy(&status.stderr);
        let tail: Vec<&str> = log.lines().rev().take(20).collect();
        let tail: Vec<&str> = tail.into_iter().rev().collect();
        bail!(
            "{ra} scip 실패 ({}). {hint}\n{}",
            status.status,
            tail.join("\n")
        );
    }
    let bytes =
        std::fs::read(&out_file).with_context(|| format!("{} 읽기 실패", out_file.display()))?;
    let _ = std::fs::remove_file(&out_file);
    Ok(bytes)
}

/// Runs git in `dir` without the repository's hooks: a build script there may have installed some
/// (qdrant's dev-dependency rusty-hook writes a `post-checkout` hook that runs `cargo install` and
/// then fails when the installed tool is not on `PATH`, which fails `git worktree add`), and the
/// history worktrees are not the user's checkouts.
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

fn load_config(o: &Options) -> anyhow::Result<Config> {
    let path = match &o.config {
        Some(p) => p.clone(),
        None => {
            let p = o.dir.join("atlas.toml");
            if !p.exists() {
                return Ok(Config::default());
            }
            p
        }
    };
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("{} 읽기 실패", path.display()))?;
    Ok(Config::from_toml(&text)?)
}

fn repo_name(o: &Options) -> anyhow::Result<String> {
    Ok(match &o.name {
        Some(n) => n.clone(),
        None => std::path::absolute(&o.dir)?
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "repo".into()),
    })
}

/// One snapshot of the checkout at `dir`.
fn snapshot(
    dir: &Path,
    scip: Option<Vec<u8>>,
    o: &Options,
    config: &Config,
    commit: BaseCommit,
    times: &mut Vec<(&'static str, f64)>,
    target_dir: Option<&Path>,
) -> anyhow::Result<(Atlas, BuildReport)> {
    let t = Instant::now();
    let workspace =
        Workspace::load(dir).with_context(|| format!("{} 의 cargo workspace", dir.display()))?;
    let bytes = match scip {
        Some(b) => b,
        None => {
            let b = index_with_rust_analyzer(dir, &o.rust_analyzer, target_dir)?;
            times.push(("색인", t.elapsed().as_secs_f64()));
            b
        }
    };
    let t = Instant::now();
    let index = Index::from_bytes(&bytes)?;
    let root = dir.to_path_buf();
    let read = move |rel: &str| std::fs::read_to_string(root.join(rel)).ok();
    let input = Input {
        index: &index,
        workspace: &workspace,
        read: &read,
        repo: Repo {
            name: repo_name(o)?,
            badge: None,
            example: None,
            version: None,
        },
        commit,
        config,
    };
    let out = atlas_extract::extract(&input);
    times.push(("추출", t.elapsed().as_secs_f64()));
    Ok(out)
}

/// Removes the worktree when dropped, also on errors.
struct Worktree<'a> {
    repo: &'a Path,
    path: PathBuf,
}

impl<'a> Worktree<'a> {
    /// A detached worktree of `repo` at `rev` for history job `job`. Its path is the same each run
    /// (from the repository's path and the job), so the build scripts and proc macros cargo builds
    /// there for rust-analyzer are found again in the shared target folder next time. A path still
    /// there (another run of the same repository, or one that was killed) gives a path of this
    /// process instead.
    fn add(repo: &'a Path, job: usize, rev: &str) -> anyhow::Result<Self> {
        use std::hash::{Hash, Hasher};
        let _ = git(repo, &["worktree", "prune"]);
        let mut h = std::collections::hash_map::DefaultHasher::new();
        std::path::absolute(repo)?.hash(&mut h);
        let tmp = std::env::temp_dir();
        let stable = tmp.join(format!("repo-atlas-wt-{:016x}-{job}", h.finish()));
        let mine = tmp.join(format!("repo-atlas-wt-{}-{job}", std::process::id()));
        let mut last = None;
        for path in [stable, mine] {
            if path.exists() {
                continue;
            }
            let p = path.to_string_lossy().into_owned();
            match git(repo, &["worktree", "add", "--detach", "--quiet", &p, rev]) {
                Ok(_) => return Ok(Self { repo, path }),
                Err(e) => last = Some(e),
            }
        }
        match last {
            Some(e) => bail!("임시 worktree를 만들지 못함 ({}): {e}", tmp.display()),
            None => bail!("임시 worktree를 만들지 못함 ({})", tmp.display()),
        }
    }
}

impl Drop for Worktree<'_> {
    fn drop(&mut self) {
        let p = self.path.to_string_lossy().into_owned();
        let _ = git(self.repo, &["worktree", "remove", "--force", &p]);
    }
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

/// Whether `a` is an ancestor of `b` (or the same commit).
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

fn rev_parse(dir: &Path, rev: &str) -> anyhow::Result<String> {
    Ok(git(
        dir,
        &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
    )?
    .trim()
    .to_string())
}

/// One extracted commit; `files` is what changed since the commit before it, none for the base.
struct Extracted {
    commit: BaseCommit,
    files: Option<Vec<FileChange>>,
    atlas: Atlas,
}

/// What one history job extracted: the snapshots of its commits in order, the last one's report
/// and the step times.
type Chunk = (
    Vec<(BaseCommit, Atlas)>,
    BuildReport,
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
    let wt = Worktree::add(&o.dir, job, start)?;
    let mut out = Vec::with_capacity(shas.len());
    let mut report = BuildReport::default();
    let mut times = Vec::new();
    for (i, sha) in shas.iter().enumerate() {
        let t = Instant::now();
        if i > 0 {
            git(&wt.path, &["checkout", "--quiet", "--detach", sha])?;
        }
        let commit = atlas_extract::git::commit(&o.dir, sha)?;
        let (atlas, r) = snapshot(
            &wt.path,
            None,
            o,
            config,
            commit.clone(),
            &mut times,
            target_dir,
        )
        .with_context(|| format!("커밋 {sha}"))?;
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
    Ok((out, report, times))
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
) -> anyhow::Result<(Vec<Extracted>, BuildReport)> {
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
    for chunk in chunks {
        let (list, r, t) = chunk?;
        times.extend(t);
        report = r;
        for (commit, atlas) in list {
            let i = out.len();
            let before = if i > 0 {
                Some(shas[i - 1].as_str())
            } else {
                prev
            };
            let files = match before {
                Some(p) => Some(history::numstat(&git(
                    &o.dir,
                    &["diff", "--numstat", "--no-renames", p, &shas[i]],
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
    Ok((out, report))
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

pub fn run(o: &Options) -> anyhow::Result<Outcome> {
    let config = load_config(o)?;
    if let Some(path) = &o.append {
        if o.commits.is_some() || o.last.is_some() || o.scip.is_some() {
            bail!("--append는 --commits, --last, --scip과 함께 쓸 수 없음");
        }
        return append(o, &config, path);
    }
    if o.to.is_some() {
        bail!("--to는 --append와 함께만 씀");
    }
    let range = match (&o.commits, o.last) {
        (Some(_), Some(_)) => bail!("--commits와 --last는 함께 쓸 수 없음"),
        (Some(r), None) => Some(r.clone()),
        (None, Some(n)) => Some(format!("HEAD~{n}..HEAD")),
        (None, None) => None,
    };
    let mut times = Vec::new();
    let Some(range) = range else {
        let scip = match &o.scip {
            Some(p) => {
                Some(std::fs::read(p).with_context(|| format!("{} 읽기 실패", p.display()))?)
            }
            None => None,
        };
        let commit = atlas_extract::git::commit(&o.dir, "HEAD").unwrap_or_else(|_| BaseCommit {
            sha: "worktree".into(),
            title: Some("커밋되지 않은 작업 트리".into()),
            pr: None,
            merged_at: None,
        });
        let (atlas, report) = snapshot(&o.dir, scip, o, &config, commit, &mut times, None)?;
        return Ok(Outcome::Built(Box::new(Built {
            atlas,
            report,
            snapshots: 1,
            commits_total: None,
            times,
        })));
    };
    if o.scip.is_some() {
        bail!("--scip은 스냅샷 하나에만 쓸 수 있음. 히스토리는 커밋마다 다시 색인함");
    }
    let Some((from, to)) = range.split_once("..") else {
        bail!("--commits는 A..B 형식")
    };
    let base = rev_parse(&o.dir, from)?;
    let list: Vec<String> = git(
        &o.dir,
        &[
            "rev-list",
            "--first-parent",
            "--reverse",
            &format!("{base}..{to}"),
        ],
    )?
    .lines()
    .map(str::to_string)
    .collect();
    let mut shas = vec![base];
    shas.extend(list);
    let (mut list, report) = walk(o, &config, None, &shas, &mut times)?;
    let rest = list.split_off(1);
    let first = list.pop().expect("base snapshot");
    let atlas = history::assemble(first.atlas, steps(rest));
    Ok(Outcome::Built(Box::new(Built {
        atlas,
        report,
        snapshots: shas.len(),
        commits_total: None,
        times: summed(times),
    })))
}

/// `--append`: the existing data plus the first-parent commits after its last commit, up to
/// `--to` (HEAD). The same data as building the whole range with `--commits`.
fn append(o: &Options, config: &Config, path: &Path) -> anyhow::Result<Outcome> {
    let mut times = Vec::new();
    let t = Instant::now();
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
        return Ok(Outcome::UpToDate { last });
    }
    if !is_ancestor(&o.dir, &last_full, &end)? {
        bail!(
            "기존 데이터의 마지막 커밋 {last}이 {end_rev}({})의 조상이 아님. 히스토리를 다시 썼거나(rebase, force push) 다른 브랜치임. --commits로 처음부터 다시 만들 것",
            &end[..last.len().min(end.len())]
        );
    }
    let list: Vec<String> = git(
        &o.dir,
        &[
            "rev-list",
            "--first-parent",
            "--reverse",
            &format!("{last_full}..{end}"),
        ],
    )?
    .lines()
    .map(str::to_string)
    .collect();
    // an ancestor reached only through a merged branch: the first-parent line skips it
    let joined = match list.first() {
        Some(first) => git(&o.dir, &["rev-parse", &format!("{first}^1")])?.trim() == last_full,
        None => false,
    };
    if !joined {
        bail!(
            "기존 데이터의 마지막 커밋 {last}이 {end_rev}의 first-parent 줄기에 없음(머지된 옆 브랜치의 커밋). --commits로 처음부터 다시 만들 것"
        );
    }
    let checked = atlas_model::validate(&value);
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
    drop(value);
    let prev = history::last_snapshot(&data);
    times.push(("기존 데이터 읽기", t.elapsed().as_secs_f64()));
    let (list, report) = walk(o, config, Some(&last_full), &list, &mut times)?;
    let added = list.len();
    let atlas = history::extend(data, prev, steps(list));
    Ok(Outcome::Built(Box::new(Built {
        commits_total: Some(atlas.commits().len()),
        atlas,
        report,
        snapshots: added,
        times: summed(times),
    })))
}

/// The report as lines for people.
pub fn text(b: &Built) -> String {
    let r = &b.report;
    let edges: Vec<String> = r.edges.iter().map(|(k, v)| format!("{k} {v}")).collect();
    let mut s = format!(
        "파일 {}, 함수 {}, 엣지 {} (추론 {}), 커맨드 {}, 테스트 {} (진입 함수 없음 {})\n",
        r.files,
        r.functions,
        if edges.is_empty() {
            "0".into()
        } else {
            edges.join(", ")
        },
        r.inferred_edges,
        r.commands,
        r.tests,
        r.tests_without_entry
    );
    s.push_str(&format!(
        "요약 없음 {}, 공통 유틸 {} (호출 지점 {} 이상), 본문 없는 trait 선언 {}, 읽지 못한 정의 {}\n",
        r.summary_missing,
        r.hubs.len(),
        r.hub_threshold,
        r.trait_declarations,
        r.unreadable.len()
    ));
    if !r.config_missing_roots.is_empty() {
        s.push_str(&format!(
            "atlas.toml 커맨드 중 시작 함수가 없어 뺀 것: {}\n",
            r.config_missing_roots.join(", ")
        ));
    }
    if let Some(total) = b.commits_total {
        s.push_str(&format!(
            "이어 붙인 커밋 {} (데이터의 커밋 {total}). 위 수치는 마지막 스냅샷\n",
            b.snapshots
        ));
    } else if b.snapshots > 1 {
        s.push_str(&format!(
            "스냅샷 {} (기준 커밋 + 커밋 {}). 위 수치는 마지막 스냅샷\n",
            b.snapshots,
            b.snapshots - 1
        ));
    }
    let times: Vec<String> = b
        .times
        .iter()
        .map(|(k, v)| format!("{k} {v:.1}초"))
        .collect();
    s.push_str(&times.join(", "));
    s.push('\n');
    s
}
