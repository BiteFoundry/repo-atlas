use super::dim;
use crate::app::{App, Focus, Middle, Mode};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

pub(super) fn footer(f: &mut Frame, area: Rect, app: &App) {
    let line = footer_line(app);
    f.render_widget(
        Paragraph::new(line).style(Style::new().bg(Color::Black)),
        area,
    );
}

fn footer_line(app: &App) -> Line<'static> {
    match &app.mode {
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
        Mode::Results { .. } => keys(
            app,
            &[
                ("↑↓", "이동"),
                ("Enter", "트리에서 보기"),
                ("/", "다시 검색"),
                ("Esc", "닫기"),
            ],
        ),
        Mode::Code { .. } => keys(
            app,
            &[
                ("↑↓ PgUp PgDn", "넘기기"),
                ("g G", "처음/끝"),
                ("Esc", "닫기"),
            ],
        ),
        Mode::Help => keys(app, &[("아무 키", "닫기")]),
        Mode::Normal | Mode::Chart { .. } if app.status.is_some() => Line::from(Span::styled(
            format!(" {}", app.status.as_deref().unwrap_or("")),
            Style::new().fg(Color::Yellow),
        )),
        Mode::Chart { .. } => keys(
            app,
            &[
                ("↑↓", "이동"),
                ("Enter", "호출 트리에서 보기"),
                ("x", "트리 표시 지우기"),
                ("Esc", "닫기"),
            ],
        ),
        Mode::History { .. } => keys(
            app,
            &[
                ("↑↓", "이동"),
                ("Enter", "이 커밋 하나 비교"),
                ("b", "기준으로"),
                ("h", "비교 끝으로"),
                ("Esc", "닫기"),
            ],
        ),
        Mode::Normal => keys(app, normal_keys(app)),
    }
}

fn keys(app: &App, pairs: &[(&str, &str)]) -> Line<'static> {
    // data with a state chart: its key before the help key
    let chart = app.chart().is_some();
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
}

fn normal_keys(app: &App) -> &'static [(&'static str, &'static str)] {
    match app.focus {
        Focus::Commands => &[
            ("↑↓", "이동"),
            ("Enter", "고르기"),
            ("f", "거르기"),
            ("/", "검색"),
            ("Tab", "다음 칸"),
            ("r", "히스토리"),
            ("o", "브라우저"),
            ("?", "도움말"),
            ("q", "끝"),
        ],
        Focus::Tree if app.middle == Middle::Impact => &[
            ("↑↓", "커맨드와 함수"),
            ("Enter", "트리에서 보기"),
            ("y", "테스트 명령 복사"),
            ("r", "히스토리"),
            ("t", "호출 트리"),
            ("o", "브라우저"),
            ("?", "도움말"),
            ("q", "끝"),
        ],
        Focus::Tree => &[
            ("↑↓", "이동"),
            ("→←", "펼치기/접기"),
            ("/", "검색"),
            ("i", "영향 범위"),
            ("r", "히스토리"),
            ("o", "브라우저"),
            ("?", "도움말"),
            ("q", "끝"),
        ],
        Focus::Detail => &[
            ("↑↓", "링크"),
            ("Enter", "따라가기"),
            ("PgUp PgDn", "넘기기"),
            ("c", "코드"),
            ("?", "도움말"),
            ("q", "끝"),
        ],
    }
}
