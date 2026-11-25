//! Repo Atlas in the terminal: the command list, the call tree, kinship, callers and callees, and
//! code, over the same engine as the web viewer. There is no graph map here; the web viewer has it.
//!
//! [`App`] holds the state and answers keys without touching the terminal, so tests drive it with
//! key lists and compare what [`screen`] draws with text files.
#![forbid(unsafe_code)]

mod app;
mod code;
mod draw;
mod impact;
mod text;

pub use app::{Action, App, Cur, Focus, Middle, line_diff};

use atlas_model::Atlas;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use std::io::{self, Write};
use unicode_width::UnicodeWidthStr;

/// Runs the app in the terminal until the user quits. `open` shows the web viewer at a state (the
/// address part after `#`, see [`App::web_hash`]) and returns a line for the key line.
pub fn run(atlas: &Atlas, open: &mut dyn FnMut(&str) -> Result<String, String>) -> io::Result<()> {
    let mut app = App::new(atlas).map_err(io::Error::other)?;
    let mut terminal = ratatui::try_init()?;
    let result = (|| loop {
        terminal.draw(|f| draw::draw(f, &mut app))?;
        let Event::Key(k) = event::read()? else {
            continue;
        };
        if k.kind == KeyEventKind::Release {
            continue;
        }
        match app.key(k) {
            Action::Quit => return Ok(()),
            Action::None => {}
            Action::Open(hash) => {
                app.status = Some("브라우저 화면을 만드는 중…".into());
                terminal.draw(|f| draw::draw(f, &mut app))?;
                app.status =
                    Some(open(&hash).unwrap_or_else(|e| format!("브라우저로 열지 못함: {e}")));
            }
            Action::Copy(text) => {
                // OSC 52: the terminal puts the text on the clipboard (tmux needs set-clipboard on)
                let mut out = io::stdout();
                write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()))?;
                out.flush()?;
                app.status =
                    Some("테스트 명령을 클립보드로 보냄 (OSC 52를 받는 터미널에서)".into());
            }
        }
    })();
    ratatui::restore();
    result
}

fn base64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

/// The screen `app` draws at `width` x `height`, as text: one line per row, trailing spaces cut.
pub fn screen(app: &mut App<'_>, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test backend");
    terminal
        .draw(|f| draw::draw(f, app))
        .expect("drawing to memory");
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..height {
        let mut line = String::new();
        let mut skip = 0;
        for x in 0..width {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            let s = buf[(x, y)].symbol();
            line.push_str(s);
            skip = s.width().saturating_sub(1);
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_pads() {
        assert_eq!(super::base64(b"cargo"), "Y2FyZ28=");
        assert_eq!(super::base64(b"ab"), "YWI=");
        assert_eq!(super::base64(b"abc"), "YWJj");
    }
}
