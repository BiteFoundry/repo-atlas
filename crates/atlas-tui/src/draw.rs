//! Drawing: three panes side by side on a wide terminal (commands, call tree, the function), one
//! pane at a time on a narrow one, with the header, the key line and the overlays.

mod detail;
mod diff;
mod footer;
mod pane;
mod tree;

use detail::detail;
use footer::footer;
pub(crate) use pane::pane;
use tree::tree;

use crate::app::{App, Focus, Middle, Mode};
use crate::code;
use crate::impact::{commit_title, history, impact};
use crate::text::{fit, width, wrap};
use atlas_engine::{ImpactKind, Reached};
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
