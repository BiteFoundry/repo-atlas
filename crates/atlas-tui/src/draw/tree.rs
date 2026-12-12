use super::{Row, blank, dim, edge_tag, fit_name, pane, verb, wrapped};
use crate::app::{App, Focus, MAX_ROWS, TreeRow};
use crate::impact::change_chip;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

/// Crates and indirect boundaries along the current command's shortest paths (wasm `summary`).
fn summary(app: &mut App) -> (usize, usize) {
    if let Some((c, k, b)) = app.summary
        && c == app.cmd
    {
        return (k, b);
    }
    let v = &app.view();
    let g = &v.graph;
    let mut seen = vec![false; app.crate_count];
    let (mut crates, mut bounds) = (0, 0);
    if let Some(r) = v.shortest(&app.command().id) {
        for &n in r.order() {
            if let Some(s) = seen.get_mut(app.node_crate[n as usize] as usize)
                && !std::mem::replace(s, true)
            {
                crates += 1;
            }
            bounds += g.out(n).filter(|(_, e)| e.kind.is_indirect()).count();
        }
    }
    app.summary = Some((app.cmd, crates, bounds));
    (crates, bounds)
}

fn tree_line(app: &App, r: &TreeRow, w: usize) -> Line<'static> {
    let f = app.function(r.id).expect("tree rows are functions");
    let caret = if !r.can_open {
        " "
    } else if r.open {
        "▾"
    } else {
        "▸"
    };
    let mut spans = vec![
        Span::raw("  ".repeat(r.depth as usize - 1)),
        Span::styled(format!("{caret} "), Style::new().fg(Color::Cyan)),
        Span::styled(format!("{} ", r.depth), dim()),
    ];
    if let Some(t) = edge_tag(app.lang, r.edge) {
        spans.push(t);
        spans.push(Span::raw(" "));
    }
    let gone = r.edge.and_then(|e| app.edge_mark(e)) == Some("del");
    let name_style = if gone {
        Style::new().add_modifier(Modifier::BOLD | Modifier::CROSSED_OUT)
    } else {
        Style::new().add_modifier(Modifier::BOLD)
    };
    let at = spans.len();
    spans.push(Span::styled(f.name.clone(), name_style));
    if let Some(ch) = app.change(r.id) {
        spans.push(Span::raw(" "));
        spans.push(change_chip(ch));
    }
    spans.push(Span::styled(
        format!(" {}", app.crate_name(&f.krate)),
        dim(),
    ));
    match r.edge.and_then(|e| app.edge_mark(e)) {
        Some("add") => spans.push(Span::styled(" [호출 추가]", Style::new().fg(Color::Green))),
        Some(_) => spans.push(Span::styled(" [호출 삭제]", Style::new().fg(Color::Red))),
        None => {}
    }
    if let Some(c) = r.edge.and_then(|e| e.cond.as_ref()) {
        spans.push(Span::styled(
            format!(" {c}"),
            Style::new().fg(Color::Gray).italic(),
        ));
    }
    if f.hub.is_some() {
        spans.push(Span::styled(" 공통 유틸", Style::new().fg(Color::LightRed)));
    }
    if let Some(a) = app.chart_tag(r.id) {
        spans.push(Span::styled(
            format!(" [{a}]"),
            Style::new().fg(Color::Magenta).add_modifier(Modifier::BOLD),
        ));
    }
    if r.cyc {
        spans.push(Span::styled(" 순환", Style::new().fg(Color::LightRed)));
    } else if r.dup {
        spans.push(Span::styled(" 위에도 나옴", dim()));
    }
    fit_name(app.lang, &mut spans, at, w);
    Line::from(spans)
}

pub(super) fn tree(f: &mut Frame, area: Rect, app: &mut App) {
    let w = usize::from(area.width.saturating_sub(3));
    let mut rows = command_rows(app, w);
    for r in &app.rows {
        rows.push(Row::pick(vec![tree_line(app, r, w)]));
    }
    if app.rows.is_empty() {
        rows.push(Row::text(vec![Line::styled(
            "핸들러가 데이터에 없습니다.",
            dim(),
        )]));
    }
    if app.rows_cut {
        rows.push(Row::text(vec![Line::styled(
            format!("… {MAX_ROWS}줄까지만 그림. 위쪽 갈래를 접으면 더 보입니다."),
            dim(),
        )]));
    }
    let title = format!("호출 트리 {}줄", app.rows.len());
    pane(
        f,
        area,
        title,
        &rows,
        &mut app.tree,
        app.focus == Focus::Tree,
    );
}

fn command_rows(app: &mut App, w: usize) -> Vec<Row> {
    let (crates, bounds) = summary(app);
    let c = app.command();
    let s = &app.view().snapshot;
    let mut title = vec![
        verb(&c.verb),
        Span::raw(" "),
        Span::styled(c.label.clone(), Style::new().add_modifier(Modifier::BOLD)),
    ];
    if let Some(t) = app.command_target(c) {
        title.push(Span::styled(format!(" · {t}"), dim()));
    }
    let mut rows = vec![Row::text(vec![Line::from(title)])];
    if let Some(d) = &c.desc {
        rows.push(wrapped(d, w, Style::new()));
    }
    let handler = s
        .functions
        .get(c.root.as_str())
        .map_or(c.root.as_str(), |f| f.name.as_str());
    rows.push(wrapped(
        &format!(
            "등록 위치 {} · 핸들러 {handler}",
            c.reg.as_deref().unwrap_or("-")
        ),
        w,
        dim(),
    ));
    rows.push(wrapped(
        &format!(
            "도달하는 함수 {}개 · 거치는 {} {crates}개 · 비동기·네트워크 경계 {bounds}곳",
            app.stats[app.cmd].0,
            app.unit()
        ),
        w,
        dim(),
    ));
    rows.push(blank());
    rows
}
