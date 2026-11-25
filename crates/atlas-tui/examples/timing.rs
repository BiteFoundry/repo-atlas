//! Times the terminal app on a large atlas: loading, the first screen, and each key with its
//! redraw (drawn to memory, as a terminal of the given size would show it).
//!
//! Keys that change the comparison are sent to a worker thread as `repo-atlas tui` does: for them
//! "key" is the key and the redraw that shows "계산 중", "shown" the time from the key until the
//! result is on screen, and "apply" the app thread's part of that (taking the result and the
//! redraw), which is when the screen does not answer keys.
//! usage: cargo run --release -p atlas-tui --example timing -- <atlas-data.json> [width height]
use atlas_model::Atlas;
use atlas_tui::{App, screen, worker};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::time::Instant;

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn max(v: &[f64]) -> f64 {
    v.iter().cloned().fold(0.0, f64::max)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("atlas-data.json");
    let w: u16 = args.next().map_or(200, |s| s.parse().expect("width"));
    let h: u16 = args.next().map_or(50, |s| s.parse().expect("height"));
    let t0 = Instant::now();
    let text = std::fs::read_to_string(&path).expect("read");
    let atlas = Atlas::from_json(&text).expect("atlas");
    let load = ms(t0);
    let t = Instant::now();
    let mut app = App::new(&atlas).expect("app");
    let new = ms(t);
    let t = Instant::now();
    screen(&mut app, w, h);
    let first = ms(t);
    println!(
        "read+parse {load:.0} ms, app {new:.0} ms, first draw {first:.0} ms, total {:.0} ms",
        ms(t0)
    );

    let k = |c| KeyEvent::new(c, KeyModifiers::NONE);
    let script: Vec<(&str, Vec<KeyCode>)> = vec![
        ("commands: down", vec![KeyCode::Down; 20]),
        ("commands: enter (new command)", vec![KeyCode::Enter]),
        ("tree: down", vec![KeyCode::Down; 30]),
        (
            "tree: open/close",
            vec![
                KeyCode::Enter,
                KeyCode::Enter,
                KeyCode::Right,
                KeyCode::Left,
            ],
        ),
        ("tree: end", vec![KeyCode::Char('G')]),
        ("tree: pgup", vec![KeyCode::PageUp; 5]),
        (
            "detail: focus, down",
            vec![KeyCode::Tab, KeyCode::Down, KeyCode::Down],
        ),
        ("detail: follow link", vec![KeyCode::Enter]),
        (
            "code view",
            vec![KeyCode::Char('c'), KeyCode::PageDown, KeyCode::Esc],
        ),
        (
            "search",
            "/handler"
                .chars()
                .map(KeyCode::Char)
                .chain([KeyCode::Enter, KeyCode::Down, KeyCode::Enter])
                .collect(),
        ),
        (
            "impact: show, down",
            vec![KeyCode::Char('i'), KeyCode::Down, KeyCode::Down],
        ),
        (
            "impact: end, page",
            vec![KeyCode::Char('G'), KeyCode::PageUp],
        ),
        (
            "impact: follow command",
            vec![KeyCode::Home, KeyCode::Enter],
        ),
        (
            "history: open, move, close",
            vec![KeyCode::Char('r'), KeyCode::Up, KeyCode::Esc],
        ),
        (
            "history: choose commit",
            vec![KeyCode::Char('r'), KeyCode::Up, KeyCode::Enter],
        ),
        (
            "history: base (b)",
            vec![
                KeyCode::Char('r'),
                KeyCode::Up,
                KeyCode::Up,
                KeyCode::Char('b'),
            ],
        ),
        (
            "history: head (h)",
            vec![KeyCode::Char('r'), KeyCode::Down, KeyCode::Char('h')],
        ),
        ("commit: previous ([)", vec![KeyCode::Char('[')]),
        ("commit: next (])", vec![KeyCode::Char(']')]),
        (
            "comparison off/on (d)",
            vec![KeyCode::Char('d'), KeyCode::Char('d')],
        ),
        // the second key comes while the first comparison is being made: only the last is shown
        (
            "[ [ [ at once",
            vec![KeyCode::Char('['), KeyCode::Char('['), KeyCode::Char('[')],
        ),
        (
            "commands: filter",
            "f1".chars()
                .map(KeyCode::Char)
                .chain([KeyCode::Enter])
                .collect(),
        ),
    ];
    std::thread::scope(|s| {
        let (tx, done) = worker(s, app.engine.clone());
        app.worker = Some(tx);
        let mut all = Vec::new();
        let (mut shown, mut apply) = (Vec::new(), Vec::new());
        for (name, keys) in script {
            let mut times = Vec::new();
            let mut start = None;
            for c in keys {
                let t = Instant::now();
                app.key(k(c));
                screen(&mut app, w, h);
                times.push(ms(t));
                if app.pending.is_some() {
                    start.get_or_insert(t);
                }
            }
            print!("{name:<32} {} keys, max {:.1} ms", times.len(), max(&times));
            if let Some(t) = start {
                // wait for the result as the event loop does, then draw it
                let (s1, a1) = loop {
                    let r = done.recv().expect("worker");
                    let ta = Instant::now();
                    if app.apply(r) {
                        screen(&mut app, w, h);
                        break (ms(t), ms(ta));
                    }
                };
                print!(", shown after {s1:.0} ms (apply+draw {a1:.1} ms)");
                shown.push(s1);
                apply.push(a1);
            }
            println!();
            all.extend(times);
        }
        all.sort_by(|a, b| a.total_cmp(b));
        println!(
            "all keys: {} , median {:.1} ms, max {:.1} ms",
            all.len(),
            all[all.len() / 2],
            all[all.len() - 1]
        );
        println!(
            "comparison changes: {}, shown after max {:.0} ms, apply+draw max {:.1} ms",
            shown.len(),
            max(&shown),
            max(&apply)
        );
        app.worker = None;
    });
    println!("tree rows {}", app.rows.len());
}
