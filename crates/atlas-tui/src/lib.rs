//! Repo Atlas in the terminal: the command list, the call tree, kinship, callers and callees, code,
//! and the state chart when the data has one, over the same engine as the web viewer. There is no
//! graph map here; the web viewer has it.
//!
//! [`App`] holds the state and answers keys without touching the terminal, so tests drive it with
//! key lists and compare what [`screen`] draws with text files.
#![forbid(unsafe_code)]

mod app;
mod chart;
mod code;
mod draw;
mod impact;
mod text;

pub use app::{
    Action, App, Cur, Focus, Helpers, Job, Link, Middle, Ready, Request, compute, compute_until,
    line_diff,
};
pub use chart::ChartPick;

use atlas_engine::{Engine, SearchIndex};
use atlas_model::Atlas;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{self, Event, KeyEvent, KeyEventKind};
use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::Scope;
use std::time::Duration;
use unicode_width::UnicodeWidthStr;

/// A thread in `scope` that takes the app's jobs (see [`App::worker`]). Each comparison asked for
/// is made at once on a thread of its own; one asked for before it stops at its next step (see
/// [`compute_until`]) and frees what it made there, so a result is only sent for the newest request
/// and the app's thread never pays for freeing outdated ones. Old comparisons are freed on threads
/// of their own too. It ends when the request sender is dropped, and what is still being made then
/// stops at its next step.
pub fn worker<'scope, 'a: 'scope>(
    scope: &'scope Scope<'scope, '_>,
    engine: Arc<Engine<'a>>,
) -> (Sender<Job<'a>>, Receiver<Ready<'a>>) {
    let (job_tx, jobs) = mpsc::channel::<Job<'a>>();
    let (done_tx, done_rx) = mpsc::channel();
    scope.spawn(move || {
        // the request whose comparison is wanted; the ones being made for others stop
        let newest = Arc::new(AtomicU64::new(0));
        while let Ok(job) = jobs.recv() {
            let (mut want, mut free) = (None, Vec::new());
            for j in std::iter::once(job).chain(jobs.try_iter()) {
                match j {
                    Job::Compute(r) => want = Some(r),
                    Job::Free(old) => free.push(old),
                }
            }
            if let Some(req) = want {
                newest.store(req.seq, Ordering::SeqCst);
                let (engine, newest, done) = (engine.clone(), newest.clone(), done_tx.clone());
                scope.spawn(move || {
                    let stop = || newest.load(Ordering::SeqCst) != req.seq;
                    if let Some(ready) = compute_until(&engine, req, &stop)
                        && !stop()
                    {
                        let _ = done.send(ready);
                    }
                });
            }
            if !free.is_empty() {
                scope.spawn(move || drop(free));
            }
        }
        newest.store(u64::MAX, Ordering::SeqCst);
    });
    (job_tx, done_rx)
}

/// Functions the index thread of [`helpers`] adds at a time before it looks for a newer snapshot:
/// enough that [`SearchIndex::add_functions`](atlas_engine::SearchIndex::add_functions) shares
/// them out among four threads (it gives each at least 1024). The memory a thread used stays with
/// it for the next, so more at a time would keep more.
const INDEX_STEP: usize = 4096;

/// Threads in `scope` for what the app leaves for later (see [`App::with_helpers`]): one makes
/// the search index of each snapshot put on screen, leaving it for a newer one asked for meanwhile,
/// and one the history's verdicts, started when the first index is sent (a search comes sooner
/// than the history, and threads of one program share its time when the machine is busy). They end
/// when the helpers are dropped (the index thread at its next step, the verdicts when made).
pub fn helpers<'scope, 'a: 'scope>(
    scope: &'scope Scope<'scope, '_>,
    engine: &Arc<Engine<'a>>,
) -> Helpers<'a> {
    let (index, jobs) = mpsc::channel();
    let (done, indexed) = mpsc::channel();
    let (tx, verdicts) = mpsc::channel();
    let verdicts_started = Arc::new(AtomicBool::new(false));
    let (engine, started) = (engine.clone(), verdicts_started.clone());
    let verdicts_next = move || {
        // unless the app asked for them first and makes them itself
        if !started.swap(true, Ordering::SeqCst) {
            let _ = tx.send(engine.verdicts());
        }
    };
    scope.spawn(move || {
        build_indexes(jobs, done, || {
            scope.spawn(verdicts_next);
        });
    });
    Helpers {
        index,
        indexed,
        verdicts,
        verdicts_started,
    }
}

fn build_indexes<'a>(
    jobs: Receiver<(u64, SearchIndex<'a>)>,
    done: Sender<(u64, SearchIndex<'a>)>,
    start_verdicts: impl FnOnce(),
) {
    let mut verdicts_next = Some(start_verdicts);
    let mut next = jobs.recv().ok();
    while let Some((n, mut ix)) = next.take() {
        loop {
            let full = ix.add_functions(INDEX_STEP);
            match jobs.try_recv() {
                // a newer snapshot is on screen: this index is not wanted (it is freed here)
                Ok(newer) => {
                    next = Some(newer);
                    break;
                }
                Err(TryRecvError::Disconnected) => return,
                Err(TryRecvError::Empty) if full => {
                    let _ = done.send((n, ix));
                    if let Some(v) = verdicts_next.take() {
                        v();
                    }
                    break;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if next.is_none() {
            next = jobs.recv().ok();
        }
    }
}

/// Runs the app in the terminal until the user quits. `open` shows the web viewer at a state (the
/// address part after `#`, see [`App::web_hash`]) and returns a line for the key line.
pub fn run(atlas: &Atlas, open: &mut dyn FnMut(&str) -> Result<String, String>) -> io::Result<()> {
    std::thread::scope(|s| {
        // the search index and the verdicts are made while the app and the first screen are
        let mut app = App::with_helpers(atlas, |e| helpers(s, e)).map_err(io::Error::other)?;
        let (tx, done) = worker(s, app.engine.clone());
        app.worker = Some(tx);
        let mut terminal = ratatui::try_init()?;
        // a panic must drop the worker's sender (and the helpers) too: the scope waits for the
        // worker, which ends with its sender, so a panic with the sender still in the app would hang
        // instead of ending
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            event_loop(&mut terminal, &mut app, &done, open)
        }));
        ratatui::restore();
        // the worker ends with its sender; the scope waits for a comparison it is still making
        app.worker = None;
        app.helpers = None;
        result.unwrap_or_else(|p| std::panic::resume_unwind(p))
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
        let Some(k) = read_key(app, done)? else {
            continue;
        };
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

fn read_key<'a>(app: &mut App<'a>, done: &Receiver<Ready<'a>>) -> io::Result<Option<KeyEvent>> {
    // while a comparison is being made, look for its result between keys
    while app.pending.is_some() {
        if let Ok(r) = done.try_recv() {
            if app.apply(r) {
                return Ok(None);
            }
            continue;
        }
        if event::poll(Duration::from_millis(15))? {
            break;
        }
    }
    // until a key comes: the search index and the rest that can wait (see `App::idle`), and
    // while helpers make them, a look every few milliseconds for what they have sent
    while !event::poll(Duration::ZERO)? && !app.idle() {
        if app.waiting() && event::poll(Duration::from_millis(5))? {
            break;
        }
    }
    match event::read()? {
        Event::Key(k) if k.kind != KeyEventKind::Release => Ok(Some(k)),
        _ => Ok(None),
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
