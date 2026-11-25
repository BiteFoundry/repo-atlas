//! Repo Atlas in the terminal: the command list, the call tree, kinship, callers and callees, and
//! code, over the same engine as the web viewer. There is no graph map here; the web viewer has it.
//!
//! [`App`] holds the state and answers keys without touching the terminal, so tests drive it with
//! key lists and compare what [`screen`] draws with text files.
#![forbid(unsafe_code)]

mod app;
mod code;
mod draw;
mod text;

pub use app::{Action, App, Focus};

use atlas_model::Atlas;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use std::io;
use unicode_width::UnicodeWidthStr;

/// Runs the app in the terminal until the user quits.
pub fn run(atlas: &Atlas) -> io::Result<()> {
    let mut app = App::new(atlas).map_err(io::Error::other)?;
    let mut terminal = ratatui::try_init()?;
    let result = (|| loop {
        terminal.draw(|f| draw::draw(f, &mut app))?;
        if let Event::Key(k) = event::read()?
            && k.kind != KeyEventKind::Release
            && app.key(k) == Action::Quit
        {
            return Ok(());
        }
    })();
    ratatui::restore();
    result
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
