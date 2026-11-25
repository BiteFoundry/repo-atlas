//! `repo-atlas build`: a Rust workspace → atlas data, through `rust-analyzer scip`.
use anyhow::{Context, bail};
use atlas_extract::{BuildReport, Input, index::Index, workspace::Workspace};
use atlas_model::schema::{Atlas, BaseCommit, Repo};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub struct Options {
    pub dir: PathBuf,
    pub scip: Option<PathBuf>,
    pub name: Option<String>,
    pub rust_analyzer: String,
}

pub struct Built {
    pub atlas: Atlas,
    pub report: BuildReport,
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

pub fn run(o: &Options) -> anyhow::Result<Built> {
    let mut times = Vec::new();
    let t = Instant::now();
    let workspace = Workspace::load(&o.dir)
        .with_context(|| format!("{} 의 cargo workspace", o.dir.display()))?;
    let bytes = match &o.scip {
        Some(p) => std::fs::read(p).with_context(|| format!("{} 읽기 실패", p.display()))?,
        None => {
            let b = index_with_rust_analyzer(&o.dir, &o.rust_analyzer)?;
            times.push(("색인", t.elapsed().as_secs_f64()));
            b
        }
    };
    let t = Instant::now();
    let index = Index::from_bytes(&bytes)?;
    let commit = atlas_extract::git::commit(&o.dir, "HEAD").unwrap_or_else(|_| BaseCommit {
        sha: "worktree".into(),
        title: Some("커밋되지 않은 작업 트리".into()),
        pr: None,
        merged_at: None,
    });
    let name = match &o.name {
        Some(n) => n.clone(),
        None => std::path::absolute(&o.dir)?
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "repo".into()),
    };
    let dir = o.dir.clone();
    let read = move |rel: &str| std::fs::read_to_string(dir.join(rel)).ok();
    let input = Input {
        index: &index,
        workspace: &workspace,
        read: &read,
        repo: Repo {
            name,
            badge: None,
            example: None,
            version: None,
        },
        commit,
    };
    let (atlas, report) = atlas_extract::extract(&input);
    times.push(("추출", t.elapsed().as_secs_f64()));
    Ok(Built {
        atlas,
        report,
        times,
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
    let times: Vec<String> = b
        .times
        .iter()
        .map(|(k, v)| format!("{k} {v:.1}초"))
        .collect();
    s.push_str(&times.join(", "));
    s.push('\n');
    s
}
