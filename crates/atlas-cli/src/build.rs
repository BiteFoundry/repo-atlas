//! `repo-atlas build`: a Rust workspace → atlas data, through `rust-analyzer scip`.
use anyhow::{Context, bail};
use atlas_extract::config::Config;
use atlas_extract::history::{self, Step};
use atlas_extract::{BuildReport, Input, index::Index, workspace::Workspace};
use atlas_model::schema::{Atlas, BaseCommit, Repo};
use std::path::{Path, PathBuf};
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
}

pub struct Built {
    pub atlas: Atlas,
    /// the last snapshot's report
    pub report: BuildReport,
    /// snapshots extracted (1 without history)
    pub snapshots: usize,
    /// (step, seconds)
    pub times: Vec<(&'static str, f64)>,
}

/// `ra` is a program and its leading arguments, split on spaces (`rustup run 1.99.1 rust-analyzer`).
fn index_with_rust_analyzer(dir: &Path, ra: &str) -> anyhow::Result<Vec<u8>> {
    let out_file = std::env::temp_dir().join(format!("repo-atlas-{}.scip", std::process::id()));
    let mut words = ra.split_whitespace();
    let program = words.next().context("--rust-analyzer가 비어 있음")?;
    let hint = "대상 저장소의 툴체인에 rust-analyzer가 없으면 rustup component add rust-analyzer, 또는 --rust-analyzer \"rustup run <툴체인> rust-analyzer\"";
    let status = std::process::Command::new(program)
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

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = std::process::Command::new("git")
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
) -> anyhow::Result<(Atlas, BuildReport)> {
    let t = Instant::now();
    let workspace =
        Workspace::load(dir).with_context(|| format!("{} 의 cargo workspace", dir.display()))?;
    let bytes = match scip {
        Some(b) => b,
        None => {
            let b = index_with_rust_analyzer(dir, &o.rust_analyzer)?;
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

impl Drop for Worktree<'_> {
    fn drop(&mut self) {
        let p = self.path.to_string_lossy().into_owned();
        let _ = git(self.repo, &["worktree", "remove", "--force", &p]);
    }
}

pub fn run(o: &Options) -> anyhow::Result<Built> {
    let config = load_config(o)?;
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
        let (atlas, report) = snapshot(&o.dir, scip, o, &config, commit, &mut times)?;
        return Ok(Built {
            atlas,
            report,
            snapshots: 1,
            times,
        });
    };
    if o.scip.is_some() {
        bail!("--scip은 스냅샷 하나에만 쓸 수 있음. 히스토리는 커밋마다 다시 색인함");
    }
    let Some((from, to)) = range.split_once("..") else {
        bail!("--commits는 A..B 형식")
    };
    let base = git(
        &o.dir,
        &["rev-parse", "--verify", &format!("{from}^{{commit}}")],
    )?
    .trim()
    .to_string();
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
    let wt = Worktree {
        repo: &o.dir,
        path: std::env::temp_dir().join(format!("repo-atlas-wt-{}", std::process::id())),
    };
    let wt_path = wt.path.to_string_lossy().into_owned();
    git(
        &o.dir,
        &["worktree", "add", "--detach", "--quiet", &wt_path, &base],
    )?;
    let total = list.len() + 1;
    let mut shas = vec![base.clone()];
    shas.extend(list);
    let mut first: Option<Atlas> = None;
    let mut steps = Vec::new();
    let mut report = BuildReport::default();
    for (i, sha) in shas.iter().enumerate() {
        let t = Instant::now();
        if i > 0 {
            git(&wt.path, &["checkout", "--quiet", "--detach", sha])?;
        }
        let commit = atlas_extract::git::commit(&o.dir, sha)?;
        let (atlas, r) = snapshot(&wt.path, None, o, &config, commit.clone(), &mut times)
            .with_context(|| format!("커밋 {sha}"))?;
        eprintln!(
            "[{}/{total}] {} {:.1}초  {}",
            i + 1,
            commit.sha,
            t.elapsed().as_secs_f64(),
            commit.title.as_deref().unwrap_or("")
        );
        report = r;
        match &first {
            None => first = Some(atlas),
            Some(_) => {
                let prev = &shas[i - 1];
                let files = history::numstat(&git(
                    &o.dir,
                    &["diff", "--numstat", "--no-renames", prev, sha],
                )?);
                steps.push(Step {
                    commit,
                    files,
                    atlas,
                });
            }
        }
    }
    drop(wt);
    let atlas = history::assemble(first.expect("base snapshot"), steps);
    // per-step times summed
    let mut summed: Vec<(&'static str, f64)> = Vec::new();
    for (k, v) in times {
        match summed.iter_mut().find(|(n, _)| *n == k) {
            Some((_, s)) => *s += v,
            None => summed.push((k, v)),
        }
    }
    Ok(Built {
        atlas,
        report,
        snapshots: total,
        times: summed,
    })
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
    if b.snapshots > 1 {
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
