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

pub use app::{Action, App, Cur, Focus, Job, Middle, Ready, Request, compute, line_diff};

use atlas_engine::Engine;
use atlas_model::Atlas;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use std::io::{self, Write};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::Scope;
use std::time::Duration;
use unicode_width::UnicodeWidthStr;

/// A thread in `scope` that makes the comparisons the app asks for (see [`App::worker`]). When
/// requests pile up while it works, it makes only the newest and drops results already outdated,
/// so the app's thread never pays for freeing them. It ends when the request sender is dropped.
pub fn worker<'scope, 'a: 'scope>(
    scope: &'scope Scope<'scope, '_>,
    engine: Arc<Engine<'a>>,
) -> (Sender<Job<'a>>, Receiver<Ready<'a>>) {
    let (job_tx, jobs) = mpsc::channel::<Job<'a>>();
    let (done_tx, done_rx) = mpsc::channel();
    scope.spawn(move || {
        // the newest request among the jobs waiting, freeing what comes with them
        let newest = |mut want: Option<Request<'a>>| {
            while let Ok(j) = jobs.try_recv() {
                match j {
                    Job::Compute(r) => want = Some(r),
                    Job::Free(old) => drop(old),
                }
            }
            want
        };
        let mut want = None;
        loop {
            want = newest(want);
            let Some(req) = want.take() else {
                // nothing to do: wait for the next job
                match jobs.recv() {
                    Ok(Job::Compute(r)) => want = Some(r),
                    Ok(Job::Free(old)) => drop(old),
                    Err(_) => return,
                }
                continue;
            };
            let ready = compute(&engine, req);
            want = newest(None);
            // asked for another one meanwhile: this one is not needed
            if want.is_none() && done_tx.send(ready).is_err() {
                return;
            }
        }
    });
    (job_tx, done_rx)
}

/// Runs the app in the terminal until the user quits. `open` shows the web viewer at a state (the
/// address part after `#`, see [`App::web_hash`]) and returns a line for the key line.
pub fn run(atlas: &Atlas, open: &mut dyn FnMut(&str) -> Result<String, String>) -> io::Result<()> {
    let mut app = App::new(atlas).map_err(io::Error::other)?;
    std::thread::scope(|s| {
        let (tx, done) = worker(s, app.engine.clone());
        app.worker = Some(tx);
        let mut terminal = ratatui::try_init()?;
        let result = event_loop(&mut terminal, &mut app, &done, open);
        ratatui::restore();
        // the worker ends with its sender; the scope waits for a comparison it is still making
        app.worker = None;
        result
    })
}

fn event_loop<'a>(
    terminal: &mut ratatui::DefaultTerminal,
    app: &mut App<'a>,
    done: &Receiver<Ready<'a>>,
    open: &mut dyn FnMut(&str) -> Result<String, String>,
) -> io::Result<()> {
    loop {
        terminal.draw(|f| draw::draw(f, app))?;
        // while a comparison is being made, look for its result between keys
        let mut applied = false;
        while app.pending.is_some() {
            if let Ok(r) = done.try_recv() {
                applied = app.apply(r);
                if applied {
                    break;
                }
                continue;
            }
            if event::poll(Duration::from_millis(15))? {
                break;
            }
        }
        if applied {
            continue;
        }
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
                terminal.draw(|f| draw::draw(f, app))?;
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
    }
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
