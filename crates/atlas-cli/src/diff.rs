//! `repo-atlas diff`: what changed between two commits, which commands it reaches, which tests to
//! run, and the PR verdict. Text for people, JSON (the golden diff format plus `nextest`, or
//! `ctest` for C and C++ data) for CI.

use anyhow::{Context, bail};
use atlas_engine::{Diff, Engine, ImpactKind, Reason, RuleId, RuleLevel, Verdict, golden};
use atlas_model::schema::TestDepKind;
use atlas_model::{Lang, Snapshot};
use std::fmt::Write as _;

/// A commit by full sha or unique prefix.
pub fn find(engine: &Engine<'_>, sha: &str) -> anyhow::Result<usize> {
    let h = engine.history();
    let hits: Vec<usize> = (0..h.len())
        .filter(|&i| h.sha(i).starts_with(sha))
        .collect();
    match hits.as_slice() {
        [i] => Ok(*i),
        [] if (0..h.len()).any(|i| sha.starts_with(h.sha(i))) => {
            bail!(
                "커밋 {sha}의 전체 ID를 이 자료의 축약 SHA로 확인할 수 없음. 저장된 SHA로 조회하거나 저장소를 다시 색인하세요"
            )
        }
        [] => bail!("커밋 {sha}이(가) 데이터에 없음"),
        _ => bail!(
            "커밋 {sha}에 맞는 커밋이 {}개. 더 길게 적으세요",
            hits.len()
        ),
    }
}

/// Resolves --base/--head: head defaults to the last commit, base to the one before head.
pub fn range(
    engine: &Engine<'_>,
    base: Option<&str>,
    head: Option<&str>,
) -> anyhow::Result<(usize, usize)> {
    let last = engine.history().len() - 1;
    let hi = head.map(|s| find(engine, s)).transpose()?.unwrap_or(last);
    let bi = match base {
        Some(s) => find(engine, s)?,
        None => hi.saturating_sub(1),
    };
    if bi > hi {
        bail!("--base가 --head보다 나중 커밋임");
    }
    Ok((bi, hi))
}

/// `lang` is the data's (`repo.lang`): Rust data gets the nextest command, C and C++ data the
/// ctest one.
pub fn json(d: &Diff<'_>, lang: Lang) -> serde_json::Value {
    let mut v = golden::diff(d);
    if lang.is_c_family() {
        v["ctest"] = d.ctest().into();
    } else {
        v["nextest"] = d.nextest().into();
    }
    v
}

fn verdict_text(v: Verdict) -> (&'static str, &'static str) {
    match v {
        Verdict::Select => ("선택 실행", "영향받는 테스트만 돌려도 됩니다"),
        Verdict::Widen => (
            "선택 범위 넓힘",
            "선택한 테스트에 규칙이 요구하는 범위를 더해 돌립니다",
        ),
        Verdict::Full => (
            "전체 실행 필요",
            "그래프로 영향 범위를 확정할 수 없어서 PR 단계에서 전체 테스트를 돌립니다",
        ),
    }
}

fn rule_label(id: RuleId) -> &'static str {
    match id {
        RuleId::Deps => "의존성 또는 빌드 파일 변경",
        RuleId::Coupling => "데이터로 결합된 코드 변경",
        RuleId::Coverage => "테스트 의존성 분석 공백",
        RuleId::Hub => "공통 유틸 변경",
        RuleId::Dyn => "dyn 구현체를 거치는 경로",
    }
}

fn kind_label(k: ImpactKind) -> &'static str {
    match k {
        ImpactKind::Dir => "직접",
        ImpactKind::Ind => "간접",
        ImpactKind::Data => "데이터 결합",
        ImpactKind::New => "새 커맨드",
    }
}

/// The report people read in a terminal or a PR comment.
pub fn text(engine: &Engine<'_>, d: &Diff<'_>, base: &Snapshot<'_>, head: &Snapshot<'_>) -> String {
    let name = |id: &str| {
        head.functions
            .get(id)
            .or_else(|| base.functions.get(id))
            .map_or(id.to_string(), |f| f.name.clone())
    };
    let group_label = |id: &str| {
        engine
            .atlas()
            .couplings
            .iter()
            .flatten()
            .find(|g| g.id == id)
            .map_or(id.to_string(), |g| g.label.clone())
    };
    let mut s = String::new();
    let commits = d.head - d.base;
    let _ = writeln!(s, "비교 {}..{} (커밋 {commits}개)", d.base_sha, d.head_sha);
    let (title, note) = verdict_text(d.verdict);
    let _ = writeln!(s, "판정: {title}. {note}");
    let hit: Vec<&str> = d
        .rules
        .iter()
        .filter(|r| r.hit && r.level != RuleLevel::Info)
        .map(|r| rule_label(r.id))
        .collect();
    let _ = writeln!(
        s,
        "걸린 규칙: {}",
        if hit.is_empty() {
            "없음".to_string()
        } else {
            hit.join(", ")
        }
    );
    let _ = writeln!(
        s,
        "바뀐 함수: 추가 {}, 수정 {}, 삭제 {}. 엣지 추가 {}, 삭제 {}",
        d.added.len(),
        d.modified.len(),
        d.removed.len(),
        d.edges_added.len(),
        d.edges_removed.len()
    );
    let _ = writeln!(s, "\n영향받는 커맨드 {}개", d.impact.len());
    for x in &d.impact {
        let c = head.commands.iter().find(|c| c.id == x.command);
        let label = c.map_or(x.command.clone(), |c| format!("{} {}", c.verb, c.label));
        let mut path: Vec<String> = x.path.iter().map(|id| name(id)).collect();
        if path.len() > 6 {
            let tail = path.split_off(path.len() - 2);
            path.truncate(2);
            path.push("…".into());
            path.extend(tail);
        }
        let extra = x
            .group
            .as_deref()
            .map(|g| format!(" ({})", group_label(g)))
            .unwrap_or_default();
        let _ = writeln!(
            s,
            "  {label}  {} {}촌{extra}  {}",
            kind_label(x.kind),
            x.d,
            path.join(" → ")
        );
    }
    let total = d.tests.len() + d.skipped.len();
    let _ = writeln!(s, "\n다시 돌릴 테스트 {} / {total}", d.tests.len());
    for t in &d.tests {
        let why = match &t.reason {
            Reason::Coverage => "분석 공백으로 확대된 실행 범위".into(),
            Reason::New => "이 비교에서 추가된 테스트".to_string(),
            Reason::Call { function, d } => {
                format!(
                    "→ {}{}",
                    name(function),
                    if *d == 1 {
                        " (직접 호출)".to_string()
                    } else {
                        format!(" ({d}단계)")
                    }
                )
            }
            Reason::Dep { id, kind } => match kind {
                TestDepKind::Const => format!("상수/정적 변경: {id}"),
                TestDepKind::Type => format!("타입 스키마 변경: {id} (타입 단위)"),
                TestDepKind::Helper => format!("테스트 헬퍼 변경: {id}"),
            },
            Reason::InputFile { path } => format!("입력 파일 변경: {path}"),
            Reason::Data { group, function } => {
                format!("데이터 결합: {} ({})", group_label(group), name(function))
            }
        };
        let _ = writeln!(s, "  {}  {why}", t.name);
    }
    let _ = writeln!(s, "\n{}", d.test_command(engine.atlas().repo.lang()));
    s
}

pub fn run<'a>(
    engine: &Engine<'a>,
    base: Option<&str>,
    head: Option<&str>,
) -> anyhow::Result<(Diff<'a>, Snapshot<'a>, Snapshot<'a>)> {
    let (bi, hi) = range(engine, base, head).context("비교 범위")?;
    Ok(engine.diff_snapshots(bi, hi))
}
