use super::{Row, dim};
use crate::app::Scroll;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};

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
    let (lines, span) = pane_lines(rows, cur, focused);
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

fn pane_lines(
    rows: &[Row],
    cur: Option<usize>,
    focused: bool,
) -> (Vec<Line<'static>>, (usize, usize)) {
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
    (lines, span)
}
