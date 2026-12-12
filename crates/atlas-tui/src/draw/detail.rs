use super::diff::diff_section;
use super::{Row, blank, dim, edge_tag, fit_name, label, pane, verb, wrapped};
use crate::app::{App, Focus};
use crate::code;
use crate::impact::change_chip;
use crate::text::{width, wrap};
use atlas_engine::Reached;
use atlas_model::schema::{Edge, Function};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

pub(super) fn detail(f: &mut Frame, area: Rect, app: &mut App) {
    let w = usize::from(area.width.saturating_sub(3));
    let id = app.inspected;
    let Some(func) = app.function(id) else {
        let mut sc = app.detail;
        pane(
            f,
            area,
            "함수".into(),
            &[],
            &mut sc,
            app.focus == Focus::Detail,
        );
        return;
    };
    let mut rows = function_rows(app, func, w);
    chart_section(app, id, w, &mut rows);
    diff_section(app, func, w, &mut rows);
    kinship_rows(app, id, w, &mut rows);
    path_rows(app, id, w, &mut rows);
    call_rows(app, func, w, &mut rows);
    code_rows(app, func, &mut rows);
    let focused = app.focus == Focus::Detail;
    pane(
        f,
        area,
        format!("함수 · {}", app.name_in(&func.name, w.saturating_sub(9))),
        &rows,
        &mut app.detail,
        focused,
    );
}

fn hub_text(f: &Function) -> Option<String> {
    f.hub
        .as_ref()
        .map(|h| format!("공통 유틸 · 저장소 전체에서 {}곳이 호출", h.callers))
}

/// The state chart's transitions whose action this function implements (the web viewer's
/// ChartSection), for data with a chart.
fn chart_section(app: &App, id: &str, w: usize, rows: &mut Vec<Row>) {
    let (Some(sc), ts) = (app.chart(), app.transitions_of(id)) else {
        return;
    };
    if ts.is_empty() {
        return;
    }
    let steps = crate::chart::bug_steps(sc);
    let one = |s: &str| {
        (sc.states.iter().find(|x| x.id == s))
            .map_or(s.to_string(), |x| x.label.replace('\n', ", "))
    };
    rows.push(blank());
    rows.push(Row::text(vec![label(format!(
        "이 함수가 구현하는 전이 {} (s 상태 차트)",
        ts.len()
    ))]));
    for i in ts {
        let t = &sc.transitions[i];
        let mut text = format!("  {} {} → {}", t.action, one(&t.from), one(&t.to));
        if steps.contains(&Some(i)) {
            text.push_str(" [버그 경로]");
        }
        rows.push(wrapped(&text, w, Style::new().fg(Color::Magenta)));
    }
}

fn fn_row(app: &App, e: Option<&Edge>, id: &str, w: usize) -> Row {
    let f = app.function(id);
    let mut spans = vec![Span::raw("  ")];
    if let Some(t) = edge_tag(app.lang, e) {
        spans.push(t);
        spans.push(Span::raw(" "));
    }
    let at = spans.len();
    spans.push(Span::raw(f.map_or(id.to_string(), |f| f.name.clone())));
    if let Some(f) = f {
        spans.push(Span::styled(
            format!(" {}", app.crate_name(&f.krate)),
            dim(),
        ));
    }
    fit_name(app.lang, &mut spans, at, w);
    Row::pick(vec![Line::from(spans)])
}

/// `file:line`, with the kind of C or C++ file beside it (`code::file_badge`).
fn location(app: &App, func: &Function) -> Vec<Span<'static>> {
    let mut spans = vec![Span::styled(
        format!("{}:{}", func.file, func.line),
        Style::new().fg(Color::Yellow),
    )];
    if let Some(b) = code::file_badge(app.lang, &func.file) {
        spans.push(Span::styled(
            format!(" [{b}]"),
            Style::new().fg(Color::Cyan),
        ));
    }
    spans
}

/// Library implementations the detail names for a function under them.
const LIB_SHOWN: usize = 3;

/// What the detail says when no command reaches the function: whether library code calls it (a
/// method of a trait from outside the workspace, `libTrait`) or reaches it through one.
fn no_kin(app: &App, id: &str) -> String {
    let v = app.view();
    let none = "  어느 외부 커맨드에서도 호출 경로가 없습니다.";
    match v.reached(id) {
        Some(Reached::Library) => {
            format!("{none} 저장소 밖 trait의 구현이라 라이브러리 코드가 부릅니다.")
        }
        Some(Reached::UnderLibrary) => {
            let all = v.library_callers(id);
            let names: Vec<&str> = (all.iter().take(LIB_SHOWN))
                .map(|x| app.function(x).map_or(*x, |f| f.name.as_str()))
                .collect();
            let more = all.len().saturating_sub(LIB_SHOWN);
            format!(
                "{none} 라이브러리가 부르는 구현에서 닿습니다: {}{}",
                names.join(", "),
                if more > 0 {
                    format!(" 외 {more}개")
                } else {
                    String::new()
                }
            )
        }
        _ => format!("{none} 테스트나 예제에서만 쓸 수 있습니다."),
    }
}

fn function_rows(app: &App, func: &Function, w: usize) -> Vec<Row> {
    let id = app.inspected;
    let bold = Style::new().add_modifier(Modifier::BOLD).fg(Color::White);
    // a long C or C++ name is shown whole, over as many lines as it needs
    let mut name: Vec<Line<'static>> = if app.lang.is_c_family() && width(&func.name) > w {
        (wrap(&func.name, w).into_iter())
            .map(|l| Line::styled(l, bold))
            .collect()
    } else {
        vec![Line::styled(func.name.clone(), bold)]
    };
    if let (Some(ch), Some(last)) = (app.change(id), name.last_mut()) {
        last.spans.push(Span::raw(" "));
        last.spans.push(change_chip(ch));
    }
    let mut loc = location(app, func);
    loc.push(Span::styled(
        format!("  {}", app.crate_name(&func.krate)),
        dim(),
    ));
    let mut rows = vec![
        Row::text(vec![label("선택한 함수")]),
        Row::text(name),
        Row::text(vec![Line::from(loc)]),
    ];
    if let Some(t) = &func.lib_trait {
        rows.push(wrapped(
            &format!("라이브러리가 부르는 구현: {t}"),
            w,
            Style::new().fg(Color::Magenta),
        ));
    }
    if let Some(s) = &func.summary {
        rows.push(wrapped(s, w, Style::new()));
    }
    if let Some(h) = hub_text(func) {
        rows.push(wrapped(&h, w, Style::new().fg(Color::LightRed)));
    }
    if let Some(n) = &func.note {
        rows.push(wrapped(n, w, Style::new().fg(Color::Yellow)));
    }
    rows
}

fn kinship_rows(app: &App, id: &str, w: usize, rows: &mut Vec<Row>) {
    let v = app.view();
    rows.push(blank());
    rows.push(Row::text(vec![label("커맨드와의 촌수")]));
    let kin = v.kinship(id);
    for k in &kin {
        let dir = if k.ind > 0 {
            Span::styled(
                format!("간접 · {}", k.via.join(", ")),
                Style::new().fg(Color::Yellow),
            )
        } else {
            Span::styled("직접", Style::new().fg(Color::Green))
        };
        rows.push(Row::pick(vec![Line::from(vec![
            Span::raw("  "),
            Span::styled(
                format!("{:>2}촌 ", k.d),
                Style::new().add_modifier(Modifier::BOLD),
            ),
            verb(&k.command.verb),
            Span::raw(format!(" {}", k.command.label)),
            Span::styled(
                app.command_target(k.command)
                    .map_or(String::new(), |t| format!(" · {t}")),
                dim(),
            ),
            Span::raw("  "),
            dir,
        ])]));
    }
    if kin.is_empty() {
        rows.push(wrapped(&no_kin(app, id), w, dim()));
    }
    let un = v.snapshot.commands.len() - kin.len();
    if un > 0 {
        rows.push(Row::text(vec![Line::styled(
            format!("  호출 경로가 없는 커맨드 {un}개"),
            dim(),
        )]));
    }
}

fn path_rows(app: &App, id: &str, w: usize, rows: &mut Vec<Row>) {
    let v = app.view();
    rows.push(blank());
    let c = app.command();
    rows.push(Row::text(vec![label(format!(
        "{} {} 에서 오는 경로",
        c.verb, c.label
    ))]));
    match v.path_to(&c.id, id) {
        Some((ids, edges)) => {
            let mut trail = String::new();
            for (i, x) in ids.iter().enumerate() {
                if i > 0 {
                    let e = edges[i - 1];
                    trail.push_str(&if e.kind.is_indirect() {
                        format!(" {} ", e.via.as_deref().unwrap_or("⇢"))
                    } else {
                        " → ".to_string()
                    });
                }
                trail.push_str(app.function(x).map_or(x, |f| f.name.as_str()));
            }
            rows.push(wrapped(&trail, w.saturating_sub(2), Style::new()));
        }
        None => rows.push(wrapped(
            "현재 커맨드에서는 이 함수에 닿지 않습니다.",
            w,
            dim(),
        )),
    }
}

fn call_rows(app: &App, func: &Function, w: usize, rows: &mut Vec<Row>) {
    let id = app.inspected;
    let v = app.view();
    rows.push(blank());
    let callers = v.callers(id);
    rows.push(Row::text(vec![label(format!(
        "호출하는 곳 {}",
        callers.len()
    ))]));
    for (from, _, e) in &callers {
        rows.push(fn_row(app, Some(e), from, w));
    }
    if callers.is_empty() {
        let is_handler = v.snapshot.commands.iter().any(|c| c.root == id);
        rows.push(Row::text(vec![Line::styled(
            if func.lib_trait.is_some() {
                "  없음. 라이브러리 코드가 부릅니다."
            } else if is_handler {
                "  없음. 외부 커맨드의 핸들러입니다."
            } else {
                "  없음. 공개 그래프 안에 호출자가 없습니다."
            },
            dim(),
        )]));
    }
    let callees: &[&Edge] = v.snapshot.edges.get(id).map(Vec::as_slice).unwrap_or(&[]);
    rows.push(Row::text(vec![label(format!(
        "호출하는 대상 {}",
        callees.len()
    ))]));
    for e in callees {
        rows.push(fn_row(app, Some(e), &e.to, w));
    }
    if callees.is_empty() {
        rows.push(Row::text(vec![Line::styled("  없음", dim())]));
    }
}

fn code_rows(app: &App, func: &Function, rows: &mut Vec<Row>) {
    rows.push(blank());
    rows.push(Row::text(vec![label("코드")]));
    let digits = width(&(func.line as usize + func.code.lines().count()).to_string());
    for (i, l) in func.code.lines().enumerate() {
        let mut spans = vec![Span::styled(
            format!("{:>digits$} ", func.line as usize + i),
            dim(),
        )];
        spans.extend(code::spans(app.lang, l, Style::new()));
        rows.push(Row::text(vec![Line::from(spans)]));
    }
}
