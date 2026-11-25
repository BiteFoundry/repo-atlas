//! Times the terminal app on a large atlas: loading, the first screen, and each key with its
//! redraw (drawn to memory, as a terminal of the given size would show it).
//! usage: cargo run --release -p atlas-tui --example timing -- <atlas-data.json> [width height]
use atlas_model::Atlas;
use atlas_tui::{App, screen};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::time::Instant;

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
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
        ("commit: previous ([)", vec![KeyCode::Char('[')]),
        (
            "comparison off/on (d)",
            vec![KeyCode::Char('d'), KeyCode::Char('d')],
        ),
        (
            "commands: filter",
            "f1".chars()
                .map(KeyCode::Char)
                .chain([KeyCode::Enter])
                .collect(),
        ),
    ];
    let mut all = Vec::new();
    for (name, keys) in script {
        let mut times = Vec::new();
        for c in keys {
            let t = Instant::now();
            app.key(k(c));
            screen(&mut app, w, h);
            times.push(ms(t));
        }
        let max = times.iter().cloned().fold(0.0, f64::max);
        println!("{name:<32} {} keys, max {max:.1} ms", times.len());
        all.extend(times);
    }
    all.sort_by(|a, b| a.total_cmp(b));
    println!(
        "all keys: {} , median {:.1} ms, max {:.1} ms",
        all.len(),
        all[all.len() / 2],
        all[all.len() - 1]
    );
    println!("tree rows {}", app.rows.len());
}
