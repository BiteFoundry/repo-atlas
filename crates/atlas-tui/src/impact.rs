//! The comparison: the impact pane (verdict, affected commands, tests, rules, changed files and
//! functions) and the commit history overlay. Sentences follow the web viewer (text.ts, panels.tsx).

use crate::app::{App, Focus, Link, Mode};
use crate::draw::{Row, blank, clear, dim, label, overlay, pane, verb, wrapped};
use atlas_engine::{
    Change, Diff, Evidence, Impact, ImpactKind, Reason, RuleId, RuleLevel, Verdict,
};
use atlas_model::schema::Command;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

pub fn change_label(c: Change) -> &'static str {
    match c {
        Change::Added => "추가",
        Change::Modified => "수정",
        Change::Removed => "삭제",
    }
}

pub fn change_chip(c: Change) -> Span<'static> {
    let color = match c {
        Change::Added => Color::Green,
        Change::Modified => Color::Yellow,
        Change::Removed => Color::Red,
    };
    Span::styled(format!("[{}]", change_label(c)), Style::new().fg(color))
}

pub fn kind_label(k: ImpactKind) -> &'static str {
    match k {
        ImpactKind::Dir => "직접",
        ImpactKind::Ind => "간접",
        ImpactKind::Data => "데이터 결합",
        ImpactKind::New => "새 커맨드",
    }
}

fn verdict_text(v: Verdict) -> (&'static str, &'static str, Color) {
    match v {
        Verdict::Select => ("선택 실행", "영향받는 테스트만 돌려도 됩니다", Color::Green),
        Verdict::Widen => (
            "선택 범위 넓힘",
            "선택한 테스트에 규칙이 요구하는 범위를 더해 돌립니다",
            Color::Yellow,
        ),
        Verdict::Full => (
            "전체 실행 필요",
            "그래프로 영향 범위를 확정할 수 없어서 PR 단계에서 전체 테스트를 돌립니다",
            Color::Red,
        ),
    }
}

fn rule_label(app: &App, r: RuleId) -> &'static str {
    match r {
        RuleId::Deps => "의존성 또는 빌드 파일 변경",
        RuleId::Coupling => "데이터로 결합된 코드 변경",
        RuleId::Coverage => "테스트 의존성 분석 공백",
        RuleId::Hub => "공통 유틸 변경",
        RuleId::Dyn if app.lang.is_c_family() => "가상 함수 구현체를 거치는 경로",
        RuleId::Dyn => "dyn 구현체를 거치는 경로",
    }
}

/// The command that runs the selected tests (the web viewer's `testCmd`): cargo nextest for
/// Rust, ctest for C and C++ ([`Diff::test_command`]).
pub fn test_command(app: &App, d: &Diff) -> String {
    d.test_command(app.lang)
}

/// The title of snapshot `i` (0 is the base commit).
pub fn commit_title(app: &App, i: usize) -> Option<String> {
    if i == 0 {
        app.atlas.base.commit.title.clone()
    } else {
        app.atlas.commits()[i - 1].title.clone()
    }
}

fn commit_meta(app: &App, i: usize) -> (Option<u64>, String) {
    if i == 0 {
        let c = &app.atlas.base.commit;
        (c.pr, c.merged_at.clone().unwrap_or_default())
    } else {
        let c = &app.atlas.commits()[i - 1];
        (c.pr, c.merged_at.clone().unwrap_or_default())
    }
}

fn name<'s>(app: &'s App<'_>, id: &'s str) -> &'s str {
    app.function(id).map_or(id, |f| f.name.as_str())
}

fn group_label<'a>(app: &App<'a>, id: &str) -> &'a str {
    app.atlas
        .couplings
        .as_deref()
        .unwrap_or_default()
        .iter()
        .find(|g| g.id == id)
        .map_or("", |g| g.label.as_str())
}

/// text.ts `ruleDetail`
fn rule_detail(app: &App, r: &atlas_engine::Rule) -> String {
    let couplings = app.atlas.couplings.as_deref().unwrap_or_default();
    match (&r.evidence, r.hit) {
        (Evidence::Coverage { gaps, paths, .. }, _) => gaps
            .iter()
            .chain(paths)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", "),
        (Evidence::Deps { paths }, true) => format!(
            "{} 변경. 함수 diff에 드러나지 않는 동작 변화가 있을 수 있다.",
            paths.join(", ")
        ),
        (Evidence::Deps { .. }, false) => {
            let l = app
                .atlas
                .policy
                .as_ref()
                .and_then(|p| p.full_run_label.as_deref());
            format!("{} 변경 없음", l.unwrap_or("전체 실행 대상 파일"))
        }
        (Evidence::Coupling { groups }, true) => {
            let parts: Vec<String> = groups
                .iter()
                .filter_map(|id| couplings.iter().find(|g| &g.id == id))
                .map(|g| format!("{}: {}", g.label, g.note.as_deref().unwrap_or("")))
                .collect();
            format!("{} 결합된 쪽에 닿는 테스트를 함께 고른다.", parts.join(" "))
        }
        (Evidence::Coupling { .. }, false) if couplings.is_empty() => {
            "등록된 데이터 결합 없음".into()
        }
        (Evidence::Coupling { .. }, false) => format!(
            "등록된 데이터 결합({})에 닿는 변경 없음",
            couplings
                .iter()
                .map(|g| g.label.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        (Evidence::Hub { functions, crates }, true) => format!(
            "{} 변경. 호출 지점이 많아 {}에 의존하는 {} 전체 테스트로 넓힌다.",
            functions
                .iter()
                .map(|id| name(app, id))
                .collect::<Vec<_>>()
                .join(", "),
            crates.join(", "),
            app.unit()
        ),
        (Evidence::Hub { .. }, false) => "공통 유틸로 표시된 함수 변경 없음".into(),
        (Evidence::Dyn, true) => "구현체 전부를 영향 범위에 넣었다.".into(),
        (Evidence::Dyn, false) if app.lang.is_c_family() => {
            "영향 경로에 가상 함수 호출 없음".into()
        }
        (Evidence::Dyn, false) => "영향 경로에 dyn 호출 없음".into(),
    }
}

/// text.ts `reasonText`
fn reason_text(app: &App, r: &Reason) -> String {
    match r {
        Reason::Coverage => "분석 공백으로 확대된 실행 범위".into(),
        Reason::New => "이 비교에서 추가된 테스트".into(),
        Reason::Call { function, d } => {
            let how = if *d == 1 {
                " (직접 호출)".to_string()
            } else {
                format!(" ({d}단계)")
            };
            format!("→ {}{how}", name(app, function))
        }
        Reason::Dep { id, kind } => match kind {
            atlas_model::schema::TestDepKind::Const => format!("상수/정적 변경: {id}"),
            atlas_model::schema::TestDepKind::Type => format!("타입 스키마 변경: {id} (타입 단위)"),
            atlas_model::schema::TestDepKind::Helper => format!("테스트 헬퍼 변경: {id}"),
        },
        Reason::InputFile { path } => format!("입력 파일 변경: {path}"),
        Reason::Data { group, function } => {
            format!(
                "데이터 결합: {} ({})",
                group_label(app, group),
                name(app, function)
            )
        }
    }
}

/// Names shown for a long list: the first 30, then how many more.
fn some(names: &[&str]) -> String {
    let mut s = names
        .iter()
        .take(30)
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    if names.len() > 30 {
        s.push_str(&format!(" 외 {}개", names.len() - 30));
    }
    s
}

/// The impact pane's rows for the comparison `d` at `w` columns.
fn rows_for(app: &App, d: &Diff, w: usize) -> Vec<Row> {
    let mut rows = Vec::new();
    header_rows(app, d, w, &mut rows);
    verdict_rows(app, d, w, &mut rows);
    command_rows(app, d, w, &mut rows);
    test_rows(app, d, w, &mut rows);
    rule_rows(app, d, w, &mut rows);
    change_rows(app, d, w, &mut rows);
    rows
}

/// The compared commits: how many, the title, the range with the PR, the merge date and the files.
fn header_rows(app: &App, d: &Diff, w: usize, rows: &mut Vec<Row>) {
    let (bi, hi) = (app.base, app.head);
    let one = hi == bi + 1;
    let h = app.engine.history();
    let title = if one {
        commit_title(app, hi).unwrap_or_default()
    } else {
        format!("{} 이후 {}개 커밋", h.sha(bi), hi - bi)
    };
    let (pr, when) = commit_meta(app, hi);
    rows.push(Row::text(vec![label(if one {
        "커밋 1개".to_string()
    } else {
        format!("커밋 {}개", hi - bi)
    })]));
    rows.push(wrapped(
        &title,
        w,
        Style::new().add_modifier(Modifier::BOLD),
    ));
    let mut range = format!("{}..{}", h.sha(bi), h.sha(hi));
    if one && let Some(pr) = pr {
        range.push_str(&format!(" · PR #{pr}"));
    }
    range.push_str(&format!(" · {when} 머지 · 파일 {}개", d.files.len()));
    rows.push(wrapped(&range, w, dim()));
    rows.push(blank());
}

/// The PR-stage verdict, the rules that decided it and the numbers of the comparison.
fn verdict_rows(app: &App, d: &Diff, w: usize, rows: &mut Vec<Row>) {
    let s = &app.view().snapshot;
    let total = d.tests.len() + d.skipped.len();
    let (vname, vdesc, vc) = verdict_text(d.verdict);
    let hit: Vec<&str> = d
        .rules
        .iter()
        .filter(|r| r.hit && r.level != RuleLevel::Info)
        .map(|r| rule_label(app, r.id))
        .collect();
    rows.push(Row::text(vec![label("PR 단계 테스트 판정")]));
    rows.push(Row::text(vec![Line::styled(
        vname,
        Style::new().fg(vc).add_modifier(Modifier::BOLD),
    )]));
    let because = if hit.is_empty() {
        "걸린 규칙이 없습니다.".to_string()
    } else {
        format!("걸린 규칙: {}.", hit.join(", "))
    };
    rows.push(wrapped(&format!("{vdesc}. {because}"), w, Style::new()));
    let fn_n = d.added.len() + d.modified.len() + d.removed.len();
    let run = if d.verdict == Verdict::Full {
        total
    } else {
        d.tests.len()
    };
    let widen = if d.verdict == Verdict::Widen && !d.hub_crates.is_empty() {
        format!(" + {} 범위", app.unit())
    } else {
        String::new()
    };
    rows.push(wrapped(
        &format!(
            "바뀐 함수 {fn_n}개 (추가 {}, 수정 {}, 삭제 {}) · 호출 관계 +{} −{} · 영향받는 커맨드 {} / {} · 실행할 테스트 {run} / {total}{widen}",
            d.added.len(),
            d.modified.len(),
            d.removed.len(),
            d.edges_added.len(),
            d.edges_removed.len(),
            d.impact.len(),
            s.commands.len()
        ),
        w,
        dim(),
    ));
    rows.push(blank());
}

/// The affected commands, each selectable, with the path to the changed function and why.
fn command_rows(app: &App, d: &Diff, w: usize, rows: &mut Vec<Row>) {
    let s = &app.view().snapshot;
    rows.push(Row::text(vec![label(format!(
        "영향받는 외부 커맨드 {}",
        d.impact.len()
    ))]));
    if d.impact.is_empty() {
        let mut t = format!(
            "바뀐 {} 함수가 없어서 호출 그래프로는 영향받는 커맨드를 찾지 못했습니다.",
            app.lang_word()
        );
        if d.verdict == Verdict::Full {
            t.push_str(" 그래서 아래 규칙에 따라 전체 테스트를 돌립니다.");
        }
        rows.push(wrapped(&t, w, dim()));
    }
    for x in &d.impact {
        let Some(ci) = app.command_index(&x.command) else {
            continue;
        };
        let c = s.commands[ci];
        let mut lines = vec![Line::from(vec![
            Span::styled(
                format!("{:>2}촌 ", x.d),
                Style::new().add_modifier(Modifier::BOLD),
            ),
            verb(&c.verb),
            Span::raw(format!(" {} ", c.label)),
            Span::styled(
                format!("[{}]", kind_label(x.kind)),
                Style::new().fg(Color::LightMagenta),
            ),
        ])];
        let trail = command_trail(app, x);
        let why = command_reason(app, x, c);
        if !trail.is_empty() {
            lines.extend(
                crate::text::wrap(&trail, w.saturating_sub(4))
                    .into_iter()
                    .map(|l| Line::raw(format!("    {l}"))),
            );
        }
        lines.extend(
            crate::text::wrap(&why, w.saturating_sub(4))
                .into_iter()
                .map(|l| Line::styled(format!("    {l}"), dim())),
        );
        rows.push(Row::pick(lines));
    }
    rows.push(blank());
}

fn command_trail(app: &App, x: &Impact) -> String {
    let mut trail = String::new();
    for (i, id) in x.path.iter().enumerate() {
        if i > 0 {
            let e = x.edges[i - 1];
            trail.push_str(&if e.kind.is_indirect() {
                format!(" {} ", e.via.as_deref().unwrap_or("⇢"))
            } else {
                " → ".to_string()
            });
        }
        trail.push_str(name(app, id));
    }
    trail
}

fn command_reason(app: &App, x: &Impact, c: &Command) -> String {
    match x.kind {
        ImpactKind::New => format!(
            "이 비교에서 새로 등록된 커맨드입니다. 등록 위치 {}",
            c.reg.as_deref().unwrap_or("")
        ),
        ImpactKind::Data => format!(
            "{}까지는 호출로 닿고, 거기서부터는 {}으로 바뀐 코드와 이어집니다. 호출 경로에는 나타나지 않는 결합입니다.",
            name(app, &x.via),
            x.group.as_deref().map_or("", |g| group_label(app, g))
        ),
        ImpactKind::Ind => format!(
            "바뀐 함수 {}까지 채널이나 네트워크를 건너 닿습니다.",
            name(app, &x.via)
        ),
        ImpactKind::Dir => format!("바뀐 함수 {}까지 호출로 바로 닿습니다.", name(app, &x.via)),
    }
}

/// The tests to run again with why each is chosen, the ones skipped, and the command that runs them.
fn test_rows(app: &App, d: &Diff, w: usize, rows: &mut Vec<Row>) {
    let total = d.tests.len() + d.skipped.len();
    rows.push(Row::text(vec![label(if d.verdict == Verdict::Full {
        "다시 돌릴 테스트 (전체 실행. 아래는 그래프로 고른 결과로, 참고용)".to_string()
    } else {
        format!("다시 돌릴 테스트 {}개", d.tests.len())
    })]));
    if d.tests.is_empty() {
        rows.push(wrapped("바뀐 함수에 닿는 테스트가 없습니다.", w, dim()));
    }
    for t in &d.tests {
        let kind = t.record.kind.as_deref().unwrap_or("");
        rows.push(Row::text(vec![Line::from(vec![
            Span::raw(format!("  {}", t.name)),
            Span::styled(format!("  {kind}  "), dim()),
            Span::styled(
                reason_text(app, &t.reason),
                Style::new().fg(if matches!(t.reason, Reason::Data { .. }) {
                    Color::LightMagenta
                } else {
                    Color::Gray
                }),
            ),
        ])]));
    }
    if d.verdict == Verdict::Full {
        rows.push(wrapped(
            &format!("PR 단계에서는 테스트 {total}개를 모두 돌립니다."),
            w,
            dim(),
        ));
    } else if !d.skipped.is_empty() {
        let names: Vec<&str> = d.skipped.iter().map(|t| t.name.as_str()).collect();
        rows.push(wrapped(
            &format!("이번에 건너뛰는 테스트 {}개: {}", names.len(), some(&names)),
            w,
            dim(),
        ));
    }
    rows.push(Row::text(
        test_command(app, d)
            .lines()
            .map(|l| Line::styled(format!("  {l}"), Style::new().fg(Color::Yellow)))
            .collect(),
    ));
    rows.push(Row::text(vec![Line::styled("  y 키로 복사", dim())]));
    rows.push(blank());
}

/// Each verdict rule, whether it applies and what it found.
fn rule_rows(app: &App, d: &Diff, w: usize, rows: &mut Vec<Row>) {
    rows.push(Row::text(vec![label("판정 규칙")]));
    for r in &d.rules {
        let st = match (r.hit, r.level) {
            (false, _) => ("해당 없음", Color::DarkGray),
            (true, RuleLevel::Full) => ("전체 실행", Color::Red),
            (true, RuleLevel::Widen) => ("범위 넓힘", Color::Yellow),
            (true, RuleLevel::Info) => ("참고", Color::Cyan),
        };
        let mut lines = vec![Line::from(vec![
            Span::styled(format!("  [{}] ", st.0), Style::new().fg(st.1)),
            Span::styled(
                rule_label(app, r.id),
                Style::new().add_modifier(Modifier::BOLD),
            ),
        ])];
        lines.extend(
            crate::text::wrap(&rule_detail(app, r), w.saturating_sub(4))
                .into_iter()
                .map(|l| Line::styled(format!("    {l}"), dim())),
        );
        rows.push(Row::text(lines));
    }
    rows.push(blank());
}

/// The changed files, the changed functions (selectable), and the note on the CI after the merge.
fn change_rows(app: &App, d: &Diff, w: usize, rows: &mut Vec<Row>) {
    let one = app.head == app.base + 1;
    rows.push(Row::text(vec![label("바뀐 파일과 함수")]));
    for f in &d.files {
        let mut spans = vec![
            Span::raw(format!("  {}", f.path)),
            Span::styled(format!(" +{}", f.add), Style::new().fg(Color::Green)),
            Span::styled(format!(" −{}", f.del), Style::new().fg(Color::Red)),
        ];
        if !one {
            spans.push(Span::styled(format!(" {}", f.sha), dim()));
        }
        rows.push(Row::text(vec![Line::from(spans)]));
    }
    let changes = app.merged().map(|m| &m.changes);
    match changes {
        Some(ch) if !ch.is_empty() => {
            for (&id, &c) in ch {
                rows.push(Row::pick(vec![Line::from(vec![
                    Span::raw("  "),
                    change_chip(c),
                    Span::raw(format!(" {}", name(app, id))),
                ])]));
            }
        }
        _ if app.lang.is_c_family() => rows.push(wrapped(
            &format!(
                "바뀐 {} 함수가 없습니다. 바뀐 것은 빌드 설정 같은 함수 밖의 파일뿐입니다.",
                app.lang_word()
            ),
            w,
            dim(),
        )),
        _ => rows.push(wrapped(
            "바뀐 Rust 함수가 없습니다. 바뀐 것은 의존성 잠금 파일뿐입니다.",
            w,
            dim(),
        )),
    }
    rows.push(blank());
    rows.push(wrapped(
        "머지 후에는 전체 CI를 한 번 더 돌립니다. 거기서 실패한 테스트가 이 선택에서 빠져 있었다면 놓침으로 기록하고, 원인을 판정 규칙에 더합니다.",
        w,
        dim(),
    ));
}

pub fn impact(f: &mut Frame, area: Rect, app: &mut App) {
    let w = usize::from(area.width.saturating_sub(3));
    let rows = match app.diff() {
        Some(d) => rows_for(app, d, w),
        None if app.engine.history().len() < 2 => vec![wrapped(
            "커밋 히스토리가 없는 데이터라 비교할 것이 없습니다.",
            w,
            dim(),
        )],
        None => vec![wrapped(
            "비교가 꺼져 있습니다. r 키로 히스토리에서 커밋을 고르거나 d 키로 비교를 켜면 바뀐 함수, 영향받는 커맨드, 다시 돌릴 테스트가 여기에 나옵니다.",
            w,
            dim(),
        )],
    };
    debug_assert_eq!(
        rows.iter().filter(|r| r.pick).count(),
        app.impact_links()
            .iter()
            .filter(|l| matches!(l, Link::Impact(..) | Link::Function(_)))
            .count()
    );
    let focused = app.focus == Focus::Tree;
    pane(f, area, "영향 범위".into(), &rows, &mut app.impact, focused);
}

pub fn history(f: &mut Frame, area: Rect, app: &mut App) {
    let box_ = overlay(
        area,
        (area.width * 3 / 4).max(70),
        area.height.saturating_sub(2),
    );
    let w = usize::from(box_.width.saturating_sub(3));
    let h = app.engine.history();
    let mut rows = Vec::new();
    for i in 0..h.len() {
        let role = if app.diff_on {
            if i == app.base {
                "기준"
            } else if i == app.head {
                "비교"
            } else {
                ""
            }
        } else if i == app.head {
            "보는 중"
        } else {
            ""
        };
        let inside = app.diff_on && i > app.base && i <= app.head;
        let chip = match app.verdicts().get(i).copied().flatten() {
            Some(v) if i > 0 => {
                let (t, _, c) = verdict_text(v);
                Span::styled(format!("[{t}]"), Style::new().fg(c))
            }
            _ => Span::styled("[릴리스]", Style::new().fg(Color::Blue)),
        };
        let (pr, when) = commit_meta(app, i);
        let mut l1 = vec![
            Span::styled(
                if inside { "┃ " } else { "  " },
                Style::new().fg(Color::Yellow),
            ),
            Span::styled(h.sha(i).to_string(), Style::new().fg(Color::Yellow)),
            Span::raw(" "),
            chip,
        ];
        if !role.is_empty() {
            l1.push(Span::styled(
                format!(" {role}"),
                Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            ));
        }
        l1.push(Span::raw(format!(
            " {}",
            commit_title(app, i).unwrap_or_default()
        )));
        let meta = match pr {
            Some(pr) => format!("    PR #{pr} · {when}"),
            None => format!("    {when}"),
        };
        rows.push(Row::pick(vec![
            Line::from(l1),
            Line::styled(crate::text::fit(&meta, w), dim()),
        ]));
    }
    let Mode::History { sc } = &mut app.mode else {
        return;
    };
    clear(f, box_);
    pane(f, box_, format!("히스토리 {}개", h.len()), &rows, sc, true);
}
