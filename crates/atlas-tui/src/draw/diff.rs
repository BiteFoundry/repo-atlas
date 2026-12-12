use super::{Row, blank, dim, label, wrapped};
use crate::app::{App, Op, line_diff};
use crate::code;
use crate::impact::change_chip;
use crate::text::width;
use atlas_engine::{Change, Diff};
use atlas_model::schema::Function;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

/// What the comparison changed in the function: the commits, the line diff, and the selected tests
/// that reach it (the web viewer's DiffSection).
pub(super) fn diff_section(app: &App, func: &Function, w: usize, rows: &mut Vec<Row>) {
    let (Some(d), Some(ch)) = (app.diff(), app.change(&func.id)) else {
        return;
    };
    rows.push(blank());
    rows.push(Row::text(vec![Line::from(vec![
        Span::styled(
            "이번 비교에서 바뀐 코드 ",
            Style::new().fg(Color::Gray).add_modifier(Modifier::BOLD),
        ),
        change_chip(ch),
    ])]));
    let by: Vec<String> = app
        .touched(&func.id)
        .into_iter()
        .map(|k| {
            let c = &app.atlas.commits()[k - 1];
            format!("{} {}", c.sha, c.title.as_deref().unwrap_or(""))
        })
        .collect();
    if !by.is_empty() {
        rows.push(wrapped(&by.join(", "), w, dim()));
    }
    code_changes(app, func, ch, rows);
    selected_tests(app, d, func, w, rows);
}

fn code_changes(app: &App, func: &Function, ch: Change, rows: &mut Vec<Row>) {
    let prev = app.merged().and_then(|m| m.previous.get(func.id.as_str()));
    let ops: Vec<Op<'_>> = match ch {
        Change::Modified => line_diff(prev.map_or("", |p| p.code.as_str()), &func.code),
        Change::Added => func
            .code
            .split('\n')
            .enumerate()
            .map(|(i, l)| ('+', l, Some(i), Some(i)))
            .collect(),
        Change::Removed => func
            .code
            .split('\n')
            .enumerate()
            .map(|(i, l)| ('-', l, Some(i), Some(i)))
            .collect(),
    };
    let count = |c: char| ops.iter().filter(|o| o.0 == c).count();
    let tally = match ch {
        Change::Modified => format!("+{} −{}", count('+'), count('-')),
        _ => crate::impact::change_label(ch).to_string(),
    };
    rows.push(Row::text(vec![Line::from(vec![
        Span::styled(
            format!("{}:{}", func.file, func.line),
            Style::new().fg(Color::Yellow),
        ),
        Span::styled(format!("  {tally}"), dim()),
    ])]));
    let last = func.line as usize + ops.len();
    let digits = width(&last.to_string());
    for (op, l, i, j) in &ops {
        let n = func.line as usize + j.or(*i).unwrap_or(0);
        let (mark, st) = match op {
            '+' => ("+", Style::new().fg(Color::Green)),
            '-' => ("-", Style::new().fg(Color::Red)),
            _ => (" ", Style::new()),
        };
        let mut spans = vec![Span::styled(format!("{n:>digits$} {mark}"), dim())];
        spans.extend(code::spans(app.lang, l, st));
        rows.push(Row::text(vec![Line::from(spans)]));
    }
}

fn selected_tests(app: &App, d: &Diff, func: &Function, w: usize, rows: &mut Vec<Row>) {
    // selected tests whose entry functions reach this one
    let g = &app.view().graph;
    if let Some(n) = g.node(&func.id) {
        let seen = g.reaches(n);
        let hit: Vec<&str> = d
            .tests
            .iter()
            .filter(|t| {
                t.record
                    .entry
                    .iter()
                    .flatten()
                    .any(|en| g.node(en).is_some_and(|e| seen[e as usize]))
            })
            .map(|t| t.name.as_str())
            .collect();
        if !hit.is_empty() {
            rows.push(Row::text(vec![label(format!(
                "이 함수에 닿는 테스트 {}",
                hit.len()
            ))]));
            rows.push(wrapped(&hit.join(", "), w, Style::new()));
        }
    }
}
