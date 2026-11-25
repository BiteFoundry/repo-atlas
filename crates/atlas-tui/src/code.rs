//! Rust code lines with the web viewer's highlighting classes (viewer/src/app/text.ts `hl`).

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use regex::Regex;
use std::sync::LazyLock;

static RX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(//[^\n]*)|("(?:\\.|[^"\\])*")|(b?'(?:\\.|[^'\\])')|(#\[[^\]]*\])|"#,
        r"\b(fn|pub|async|await|let|mut|if|else|match|for|while|loop|in|return|impl|trait|struct|enum|use|mod|self|Self|Some|None|Ok|Err|move|ref|where|as|const|static|crate|super|continue|break|dyn|true|false)\b|",
        r"\b([A-Z][A-Za-z0-9_]*)\b|\b([a-z_][a-z0-9_]*)!|\b(\d[\d_]*)\b|('[a-z_]+)"
    ))
    .expect("highlight pattern")
});

fn style(group: usize) -> Style {
    let c = match group {
        1 => Color::DarkGray,
        2 | 3 => Color::Green,
        4 => Color::Magenta,
        5 => return Style::new().fg(Color::Blue).add_modifier(Modifier::BOLD),
        6 => Color::Yellow,
        7 => Color::Cyan,
        _ => Color::LightRed,
    };
    Style::new().fg(c)
}

/// One line of code as styled spans.
pub fn spans(line: &str, base: Style) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    let mut last = 0;
    for caps in RX.captures_iter(line) {
        let m = caps.get(0).expect("whole match");
        let group = (1..caps.len())
            .find(|&i| caps.get(i).is_some())
            .unwrap_or(0);
        if m.start() > last {
            out.push(Span::styled(line[last..m.start()].to_string(), base));
        }
        out.push(Span::styled(
            m.as_str().to_string(),
            base.patch(style(group)),
        ));
        last = m.end();
    }
    if last < line.len() {
        out.push(Span::styled(line[last..].to_string(), base));
    }
    out
}
