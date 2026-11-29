//! Drawing: three panes side by side on a wide terminal (commands, call tree, the function), one
//! pane at a time on a narrow one, with the header, the key line and the overlays.

use crate::app::{App, Focus, MAX_ROWS, Middle, Mode, Scroll, TreeRow, line_diff};
use crate::code;
use crate::impact::{change_chip, commit_title, history, impact};
use crate::text::{fit, width, wrap};
use atlas_engine::{Change, ImpactKind, Reached};
use atlas_model::Lang;
use atlas_model::schema::{Command, Edge, EdgeKind, Function};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};

/// Narrower than this, one pane at a time.
const WIDE: u16 = 110;

/// A pane's row: its lines, and whether the cursor stops on it.
pub(crate) struct Row {
    pub(crate) lines: Vec<Line<'static>>,
    pub(crate) pick: bool,
}

impl Row {
    pub(crate) fn text(lines: Vec<Line<'static>>) -> Self {
        Self { lines, pick: false }
    }
    pub(crate) fn pick(lines: Vec<Line<'static>>) -> Self {
        Self { lines, pick: true }
    }
}

pub(crate) fn dim() -> Style {
    Style::new().fg(Color::DarkGray)
}
pub(crate) fn label(s: impl Into<String>) -> Line<'static> {
    Line::styled(
        s.into(),
        Style::new().fg(Color::Gray).add_modifier(Modifier::BOLD),
    )
}
pub(crate) fn blank() -> Row {
    Row::text(vec![Line::raw("")])
}
pub(crate) fn wrapped(s: &str, w: usize, style: Style) -> Row {
    Row::text(
        wrap(s, w)
            .into_iter()
            .map(|l| Line::styled(l, style))
            .collect(),
    )
}

pub(crate) fn verb(v: &str) -> Span<'static> {
    let c = match v {
        "GET" => Color::Cyan,
        "POST" | "PUT" => Color::Yellow,
        "DELETE" => Color::Red,
        "gRPC" => Color::Magenta,
        "CLI" => Color::Green,
        _ => Color::Blue,
    };
    Span::styled(
        v.to_string(),
        Style::new().fg(c).add_modifier(Modifier::BOLD),
    )
}

/// The web viewer's edge tags (text.ts `EK`): the edge's own name, else the kind's.
pub(crate) fn edge_tag(lang: Lang, e: Option<&Edge>) -> Option<Span<'static>> {
    let e = e?;
    let (name, c) = match e.kind {
        EdgeKind::Mw => ("미들웨어", Color::Blue),
        EdgeKind::Dyn if lang.is_c_family() => ("가상 호출", Color::Magenta),
        EdgeKind::Dyn => ("dyn 구현체", Color::Magenta),
        EdgeKind::Chan => ("채널 ⇢", Color::Yellow),
        EdgeKind::Net => ("네트워크 ⇢", Color::Cyan),
        EdgeKind::Call | EdgeKind::Spawn => return None,
    };
    let text = e.via.clone().unwrap_or_else(|| name.to_string());
    Some(Span::styled(format!("[{text}]"), Style::new().fg(c)))
}

fn hub_text(f: &Function) -> Option<String> {
    f.hub
        .as_ref()
        .map(|h| format!("공통 유틸 · 저장소 전체에서 {}곳이 호출", h.callers))
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let [head, body, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .areas(f.area());
    header(f, head, app);
    app.page = body.height.saturating_sub(2);
    if body.width >= WIDE {
        let [a, b, c] = Layout::horizontal([
            Constraint::Length(34),
            Constraint::Fill(1),
            Constraint::Fill(1),
        ])
        .areas(body);
        commands(f, a, app);
        middle(f, b, app);
        detail(f, c, app);
    } else {
        match app.focus {
            Focus::Commands => commands(f, body, app),
            Focus::Tree => middle(f, body, app),
            Focus::Detail => detail(f, body, app),
        }
    }
    footer(f, foot, app);
    match &app.mode {
        Mode::Results { .. } => results(f, body, app),
        Mode::Code { .. } => code_view(f, body, app),
        Mode::Help => help(f, body, app.chart().is_some(), app.lang),
        Mode::History { .. } => history(f, body, app),
        Mode::Chart { .. } => crate::chart::chart_view(f, body, app),
        _ => {}
    }
}

fn middle(f: &mut Frame, area: Rect, app: &mut App) {
    match app.middle {
        Middle::Tree => tree(f, area, app),
        Middle::Impact => impact(f, area, app),
    }
}

fn header(f: &mut Frame, area: Rect, app: &App) {
    let a = app.atlas;
    let h = app.engine.history();
    let title = commit_title(app, app.head);
    let mut spans = Vec::new();
    if area.width < WIDE {
        for (i, (fo, name)) in [
            (Focus::Commands, "커맨드"),
            (Focus::Tree, ""),
            (Focus::Detail, "함수"),
        ]
        .into_iter()
        .enumerate()
        {
            let name = match (fo, app.middle) {
                (Focus::Tree, Middle::Tree) => "호출 트리",
                (Focus::Tree, Middle::Impact) => "영향 범위",
                _ => name,
            };
            let s = format!(" {} {name} ", i + 1);
            spans.push(if fo == app.focus {
                Span::styled(s, Style::new().add_modifier(Modifier::REVERSED))
            } else {
                Span::styled(s, dim())
            });
        }
        spans.push(Span::styled(" │ ", dim()));
    }
    spans.push(Span::styled(
        " Repo Atlas ",
        Style::new().add_modifier(Modifier::BOLD),
    ));
    spans.push(Span::raw(a.repo.name.clone()));
    if let Some(b) = &a.repo.badge {
        spans.push(Span::styled(format!(" {b}"), dim()));
    }
    spans.push(Span::styled("  │  ", dim()));
    if app.diff_on {
        spans.push(Span::styled("비교 ", dim()));
        spans.push(Span::styled(
            format!("{}..{}", h.sha(app.base), h.sha(app.head)),
            Style::new().fg(Color::Yellow),
        ));
    } else {
        spans.push(Span::styled("보는 중 ", dim()));
        spans.push(Span::styled(
            h.sha(app.head).to_string(),
            Style::new().fg(Color::Yellow),
        ));
    }
    if let Some(t) = title {
        spans.push(Span::raw(format!(" {t}")));
    }
    if let Some(r) = app.pending {
        let want = if r.on {
            format!("{}..{}", h.sha(r.base), h.sha(r.head))
        } else {
            h.sha(r.head).to_string()
        };
        spans.push(Span::styled(
            format!("  계산 중 {want}…"),
            Style::new().fg(Color::Black).bg(Color::Yellow),
        ));
    }
    spans.push(Span::styled("  │  ", dim()));
    spans.push(Span::raw(format!(
        "함수 {} · 커맨드 {}",
        app.view().snapshot.functions.len(),
        app.view().snapshot.commands.len()
    )));
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn footer(f: &mut Frame, area: Rect, app: &App) {
    // data with a state chart: its key before the help key
    let chart = app.chart().is_some();
    let keys = |pairs: &[(&str, &str)]| {
        let mut v = Vec::new();
        for &(k, what) in pairs {
            if chart && k == "?" && matches!(app.mode, Mode::Normal) {
                v.push(Span::styled(" s", Style::new().fg(Color::Cyan)));
                v.push(Span::raw(" 상태 차트 "));
            }
            v.push(Span::styled(format!(" {k}"), Style::new().fg(Color::Cyan)));
            v.push(Span::raw(format!(" {what} ")));
        }
        Line::from(v)
    };
    let line = match &app.mode {
        Mode::Filter => Line::from(vec![
            Span::styled(" 거르기: ", Style::new().fg(Color::Cyan)),
            Span::raw(format!("{}▏", app.filter)),
            Span::styled("  Enter 끝  Esc 지우기", dim()),
        ]),
        Mode::Search(q) => Line::from(vec![
            Span::styled(" 코드 검색: ", Style::new().fg(Color::Cyan)),
            Span::raw(format!("{q}▏")),
            Span::styled("  Enter 찾기  Esc 닫기", dim()),
        ]),
        Mode::Results { .. } => keys(&[
            ("↑↓", "이동"),
            ("Enter", "트리에서 보기"),
            ("/", "다시 검색"),
            ("Esc", "닫기"),
        ]),
        Mode::Code { .. } => keys(&[
            ("↑↓ PgUp PgDn", "넘기기"),
            ("g G", "처음/끝"),
            ("Esc", "닫기"),
        ]),
        Mode::Help => keys(&[("아무 키", "닫기")]),
        Mode::Chart { .. } if app.status.is_some() => Line::from(Span::styled(
            format!(" {}", app.status.as_deref().unwrap_or("")),
            Style::new().fg(Color::Yellow),
        )),
        Mode::Chart { .. } => keys(&[
            ("↑↓", "이동"),
            ("Enter", "호출 트리에서 보기"),
            ("x", "트리 표시 지우기"),
            ("Esc", "닫기"),
        ]),
        Mode::History { .. } => keys(&[
            ("↑↓", "이동"),
            ("Enter", "이 커밋 하나 비교"),
            ("b", "기준으로"),
            ("h", "비교 끝으로"),
            ("Esc", "닫기"),
        ]),
        Mode::Normal if app.status.is_some() => Line::from(Span::styled(
            format!(" {}", app.status.as_deref().unwrap_or("")),
            Style::new().fg(Color::Yellow),
        )),
        Mode::Normal => match app.focus {
            Focus::Commands => keys(&[
                ("↑↓", "이동"),
                ("Enter", "고르기"),
                ("f", "거르기"),
                ("/", "검색"),
                ("Tab", "다음 칸"),
                ("r", "히스토리"),
                ("o", "브라우저"),
                ("?", "도움말"),
                ("q", "끝"),
            ]),
            Focus::Tree if app.middle == Middle::Impact => keys(&[
                ("↑↓", "커맨드와 함수"),
                ("Enter", "트리에서 보기"),
                ("y", "테스트 명령 복사"),
                ("r", "히스토리"),
                ("t", "호출 트리"),
                ("o", "브라우저"),
                ("?", "도움말"),
                ("q", "끝"),
            ]),
            Focus::Tree => keys(&[
                ("↑↓", "이동"),
                ("→←", "펼치기/접기"),
                ("/", "검색"),
                ("i", "영향 범위"),
                ("r", "히스토리"),
                ("o", "브라우저"),
                ("?", "도움말"),
                ("q", "끝"),
            ]),
            Focus::Detail => keys(&[
                ("↑↓", "링크"),
                ("Enter", "따라가기"),
                ("PgUp PgDn", "넘기기"),
                ("c", "코드"),
                ("?", "도움말"),
                ("q", "끝"),
            ]),
        },
    };
    f.render_widget(
        Paragraph::new(line).style(Style::new().bg(Color::Black)),
        area,
    );
}

/// Draws `rows` in a bordered pane and keeps the cursor's row in sight. The cursor's first line
/// starts with ▶ in the focused pane and ▷ in the others.
pub(crate) fn pane(
    f: &mut Frame,
    area: Rect,
    title: String,
    rows: &[Row],
    sc: &mut Scroll,
    focused: bool,
) {
    let border = if focused {
        Style::new().fg(Color::Cyan)
    } else {
        dim()
    };
    let block = Block::bordered()
        .title(Span::styled(
            format!(" {title} "),
            Style::new().add_modifier(Modifier::BOLD),
        ))
        .border_style(border);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let h = usize::from(inner.height);
    let picks: Vec<usize> = (0..rows.len()).filter(|&i| rows[i].pick).collect();
    sc.cursor = sc.cursor.min(picks.len().saturating_sub(1));
    let cur = picks.get(sc.cursor).copied();
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut span = (0, 0);
    for (i, r) in rows.iter().enumerate() {
        let mine = Some(i) == cur;
        if mine {
            span.0 = lines.len();
        }
        for (j, l) in r.lines.iter().enumerate() {
            let mark = match (mine && j == 0, focused) {
                (true, true) => "▶",
                (true, false) => "▷",
                _ => " ",
            };
            let mut spans = vec![Span::styled(mark, Style::new().fg(Color::Cyan))];
            spans.extend(l.spans.iter().cloned());
            let mut line = Line::from(spans);
            if mine {
                line = line.patch_style(Style::new().bg(if focused {
                    Color::Indexed(237)
                } else {
                    Color::Indexed(235)
                }));
            }
            lines.push(line);
        }
        if mine {
            span.1 = lines.len();
        }
    }
    if sc.follow && cur.is_some() {
        if span.0 < sc.offset {
            sc.offset = span.0;
        } else if span.1 > sc.offset + h {
            sc.offset = span.1.saturating_sub(h).min(span.0);
        }
        sc.follow = false;
    }
    sc.offset = sc.offset.min(lines.len().saturating_sub(h));
    let shown: Vec<Line<'static>> = lines.into_iter().skip(sc.offset).take(h).collect();
    f.render_widget(Paragraph::new(shown), inner);
}

fn commands(f: &mut Frame, area: Rect, app: &mut App) {
    let w = usize::from(area.width.saturating_sub(3));
    let vis = app.visible_commands();
    let s = &app.view().snapshot;
    let mut rows = Vec::new();
    if !app.filter.is_empty() || matches!(app.mode, Mode::Filter) {
        rows.push(Row::text(vec![Line::from(vec![
            Span::styled("거르기 ", Style::new().fg(Color::Cyan)),
            Span::raw(app.filter.clone()),
        ])]));
    }
    let mut group: Option<&str> = None;
    for &i in &vis {
        let c: &Command = s.commands[i];
        if group != Some(c.group.as_str()) {
            group = Some(c.group.as_str());
            let n = vis
                .iter()
                .filter(|&&j| s.commands[j].group == c.group)
                .count();
            rows.push(Row::text(vec![label(format!("{}  {n}", c.group))]));
        }
        let (n, far) = app.stats[i];
        let mark = if i == app.cmd { "● " } else { "  " };
        let desc = match c.desc.as_deref() {
            Some(d) if !d.is_empty() => format!("{d} · "),
            _ => String::new(),
        };
        rows.push(Row::pick(vec![
            {
                let mut l1 = vec![
                    Span::styled(mark, Style::new().fg(Color::Cyan)),
                    verb(&c.verb),
                    Span::raw(" "),
                ];
                let room = w.saturating_sub(3 + width(&c.verb));
                match app.command_target(c) {
                    // the target after the path tells same-looking commands apart; the path is
                    // cut first so the target stays in sight
                    Some(t) => {
                        let tag = format!(" · {t}");
                        let path = fit(&c.label, room.saturating_sub(width(&tag)).max(1));
                        let left = room.saturating_sub(width(&path));
                        l1.push(Span::raw(path));
                        l1.push(Span::styled(fit(&tag, left), dim()));
                    }
                    None => l1.push(Span::raw(fit(&c.label, room))),
                }
                Line::from(l1)
            },
            {
                let mut l2 = vec![Span::raw("  ")];
                let badge = app
                    .diff()
                    .and_then(|d| d.impact.iter().find(|x| x.command == c.id));
                if let Some(x) = badge {
                    let t = match x.kind {
                        ImpactKind::New => "새 커맨드".to_string(),
                        k => format!("영향 {}촌 · {}", x.d, crate::impact::kind_label(k)),
                    };
                    l2.push(Span::styled(
                        format!("[{t}] "),
                        Style::new().fg(Color::LightMagenta),
                    ));
                }
                let used = width(&l2.iter().map(|s| s.content.as_ref()).collect::<String>());
                l2.push(Span::styled(
                    fit(
                        &format!("{desc}함수 {n}개 · 최대 {far}촌"),
                        w.saturating_sub(used),
                    ),
                    dim(),
                ));
                Line::from(l2)
            },
        ]));
    }
    if vis.is_empty() {
        rows.push(Row::text(vec![Line::styled(
            "맞는 커맨드가 없습니다.",
            dim(),
        )]));
    }
    let title = format!("커맨드 {}/{}", vis.len(), s.commands.len());
    pane(
        f,
        area,
        title,
        &rows,
        &mut app.cmds,
        app.focus == Focus::Commands,
    );
}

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

/// `name` cut so that the spans around it fit `w` columns (C and C++ data; Rust data keeps it).
fn fit_name(lang: Lang, spans: &mut [Span<'static>], at: usize, w: usize) {
    if !lang.is_c_family() {
        return;
    }
    let others: usize = (spans.iter().enumerate())
        .filter(|&(i, _)| i != at)
        .map(|(_, s)| width(&s.content))
        .sum();
    let name = crate::text::short_name(&spans[at].content, w.saturating_sub(others).max(8));
    spans[at].content = name.into();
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

fn tree(f: &mut Frame, area: Rect, app: &mut App) {
    let w = usize::from(area.width.saturating_sub(3));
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

/// What the comparison changed in the function: the commits, the line diff, and the selected tests
/// that reach it (the web viewer's DiffSection).
fn diff_section(app: &App, func: &Function, w: usize, rows: &mut Vec<Row>) {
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
    let prev = app.merged().and_then(|m| m.previous.get(func.id.as_str()));
    let ops: Vec<(char, &str, Option<usize>, Option<usize>)> = match ch {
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
    // selected tests whose entry functions reach this one
    let g = &app.view().graph;
    let tests = app.atlas.tests.as_deref().unwrap_or_default();
    if let Some(n) = g.node(&func.id) {
        let seen = g.reaches(n);
        let hit: Vec<&str> = d
            .tests
            .iter()
            .filter(|t| {
                tests.get(t.index).is_some_and(|t| {
                    t.entry
                        .iter()
                        .flatten()
                        .any(|en| g.node(en).is_some_and(|e| seen[e as usize]))
                })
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

/// Where a search hit stands when no command reaches it.
fn unreached_note(app: &App, f: &Function) -> String {
    match app.view().reached(&f.id) {
        Some(Reached::Library) => {
            let t = f.lib_trait.as_deref().unwrap_or("");
            format!(
                "라이브러리가 부르는 구현 · {}",
                t.rsplit("::").next().unwrap_or(t)
            )
        }
        Some(Reached::UnderLibrary) => "라이브러리가 부르는 구현에서 닿음".to_string(),
        _ => "외부 커맨드와 연결 없음".to_string(),
    }
}

fn detail(f: &mut Frame, area: Rect, app: &mut App) {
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
    let v = &app.view();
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
    chart_section(app, id, w, &mut rows);
    diff_section(app, func, w, &mut rows);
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

/// Clears `r` for an overlay. A two-column character just left of it would cover the overlay's
/// left border (terminals skip the cell a wide character covers), so that one becomes a space.
pub(crate) fn clear(f: &mut Frame, r: Rect) {
    f.render_widget(Clear, r);
    if r.x == 0 {
        return;
    }
    let buf = f.buffer_mut();
    for y in r.y..r.bottom() {
        let c = &mut buf[(r.x - 1, y)];
        if width(c.symbol()) > 1 {
            c.set_symbol(" ");
        }
    }
}

pub(crate) fn overlay(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

fn results(f: &mut Frame, area: Rect, app: &mut App) {
    let box_ = overlay(
        area,
        (area.width * 4 / 5).max(60),
        area.height.saturating_sub(2),
    );
    let w = usize::from(box_.width.saturating_sub(3));
    // what the hits no command reaches say, read before the mode is borrowed to scroll
    let unreached: Vec<String> = match &app.mode {
        Mode::Results { hits, .. } => (hits.iter())
            .map(|h| {
                if h.near.is_some() {
                    String::new()
                } else {
                    unreached_note(app, h.f)
                }
            })
            .collect(),
        _ => Vec::new(),
    };
    let lang = app.lang;
    let Mode::Results { q, hits, sc } = &mut app.mode else {
        return;
    };
    let top = hits.first().map_or(1, |h| h.score.max(1));
    let mut rows = Vec::new();
    for (h, note) in hits.iter().zip(unreached) {
        let bar = (h.score * 8).div_ceil(top) as usize;
        let near = match &h.near {
            Some(n) => format!(
                "가장 가까운 커맨드 {} {} · {}촌{}",
                n.command.verb,
                n.command.label,
                n.d,
                if n.ind > 0 { " · 간접" } else { "" }
            ),
            None => note,
        };
        let mut first = vec![
            Span::styled(h.f.name.clone(), Style::new().add_modifier(Modifier::BOLD)),
            Span::raw(" "),
            Span::styled("■".repeat(bar), Style::new().fg(Color::Cyan)),
            Span::styled("□".repeat(8 - bar.min(8)), dim()),
        ];
        fit_name(lang, &mut first, 0, w);
        rows.push(Row::pick(vec![
            Line::from(first),
            Line::raw(fit(
                &format!("  {}", h.f.summary.as_deref().unwrap_or("")),
                w,
            )),
            Line::styled(fit(&format!("  {near}"), w), dim()),
        ]));
    }
    if hits.is_empty() {
        rows.push(Row::text(vec![Line::styled(
            "맞는 코드를 찾지 못했습니다. 다른 말로 물어보세요.",
            dim(),
        )]));
    }
    rows.push(blank());
    rows.push(wrapped(
        "이름, 경로, 요약, 문서 주석의 BM25에 호출 그래프 보정을 더해 순위를 매깁니다(웹 화면과 같은 규칙).",
        w,
        dim(),
    ));
    let title = format!("\"{q}\" 결과 {}개", hits.len());
    clear(f, box_);
    pane(f, box_, title, &rows, sc, true);
}

fn code_view(f: &mut Frame, area: Rect, app: &mut App) {
    let Some(func) = app.function(app.inspected) else {
        return;
    };
    let digits = width(&(func.line as usize + func.code.lines().count()).to_string());
    let lines: Vec<Line> = func
        .code
        .lines()
        .enumerate()
        .map(|(i, l)| {
            let mut spans = vec![Span::styled(
                format!(" {:>digits$} │ ", func.line as usize + i),
                dim(),
            )];
            spans.extend(code::spans(app.lang, l, Style::new()));
            Line::from(spans)
        })
        .collect();
    let krate = app.crate_name(&func.krate);
    let badge = code::file_badge(app.lang, &func.file).map_or(String::new(), |b| format!(" [{b}]"));
    let place = format!("  {}:{}{badge}  {krate} ", func.file, func.line);
    let room = usize::from(area.width.saturating_sub(4)).saturating_sub(width(&place));
    let title = format!(" {}{place}", app.name_in(&func.name, room));
    let h = usize::from(area.height.saturating_sub(2));
    let Mode::Code { offset } = &mut app.mode else {
        return;
    };
    *offset = (*offset).min(lines.len().saturating_sub(h));
    let block = Block::bordered()
        .title(Span::styled(
            title,
            Style::new().add_modifier(Modifier::BOLD),
        ))
        .border_style(Style::new().fg(Color::Cyan));
    let shown: Vec<Line> = lines.into_iter().skip(*offset).take(h).collect();
    clear(f, area);
    f.render_widget(Paragraph::new(shown).block(block), area);
}

fn help(f: &mut Frame, area: Rect, chart: bool, lang: Lang) {
    let mut text = vec![
        (
            "Tab / Shift-Tab, 1 2 3",
            "칸 옮기기: 커맨드, 가운데(트리나 영향 범위), 함수",
        ),
        ("t / i", "가운데 칸: 호출 트리 / 영향 범위"),
        ("r", "히스토리: Enter 커밋 하나, b 기준, h 비교 끝"),
        ("[ ]", "앞 커밋, 뒤 커밋 하나 비교"),
        ("d", "비교 켜기와 끄기"),
        (
            "y",
            if lang.is_c_family() {
                "다시 돌릴 테스트의 ctest 명령 복사 (OSC 52)"
            } else {
                "다시 돌릴 테스트의 nextest 명령 복사 (OSC 52)"
            },
        ),
        (
            "o",
            "브라우저로 열기: 같은 커맨드, 함수, 비교의 그래프 지도",
        ),
        ("↑ ↓ / j k, PgUp PgDn, g G", "이동"),
        ("Enter", "커맨드 고르기, 트리 펼치기/접기, 링크 따라가기"),
        ("→ ←  / l h", "트리 펼치기와 접기, 위 단계로"),
        ("f", "커맨드 거르기"),
        ("/", "코드 검색: 함수 이름, 요약, 키워드"),
        ("c", "선택한 함수의 코드 전체"),
        ("q, Ctrl-C", "끝내기"),
    ];
    if chart {
        let at = text.len() - 1;
        text.insert(at, ("s", "상태 차트: 상태, 전이와 구현 함수, 버그 경로"));
    }
    let mut lines: Vec<Line> = text
        .iter()
        .map(|(k, v)| {
            Line::from(vec![
                Span::styled(format!(" {k:<28}"), Style::new().fg(Color::Cyan)),
                Span::raw(v.to_string()),
            ])
        })
        .collect();
    lines.push(Line::raw(""));
    for l in wrap(
        "촌수는 커맨드 핸들러를 1촌으로 두고 가장 짧은 호출 경로의 단계 수입니다. 간접은 채널, 별도 태스크, 네트워크를 한 번 이상 건넌다는 뜻입니다. 그래프 지도는 o 키로 연 웹 화면에서 봅니다.",
        70,
    ) {
        lines.push(Line::styled(format!(" {l}"), dim()));
    }
    let box_ = overlay(area, 90, lines.len() as u16 + 2);
    clear(f, box_);
    let block = Block::bordered()
        .title(Span::styled(
            " 도움말 ",
            Style::new().add_modifier(Modifier::BOLD),
        ))
        .border_style(Style::new().fg(Color::Cyan));
    f.render_widget(Paragraph::new(lines).block(block), box_);
}
