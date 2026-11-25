//! The screens the app draws for key lists, against text files in tests/screens/.
//! `UPDATE_SCREENS=1 cargo test -p atlas-tui` writes the files again; review them with git diff.

use atlas_model::Atlas;
use atlas_tui::{App, Job, compute, screen, worker};
use pretty_assertions::assert_eq;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn load(fixture: &str) -> Atlas {
    let p = root()
        .join("fixtures")
        .join(fixture)
        .join("atlas-data.json");
    let text = std::fs::read_to_string(&p).expect("fixture");
    Atlas::from_json(&text).expect("atlas")
}

/// Keys separated by spaces: names (down, up, left, right, enter, tab, btab, esc, pgdn, pgup, bs)
/// or single characters; `'text` types the text and `$sample` the data's first sample question.
fn press(app: &mut App<'_>, keys: &str, sample: &str) {
    for k in keys.split(' ').filter(|k| !k.is_empty()) {
        let codes: Vec<KeyCode> = match k {
            "down" => vec![KeyCode::Down],
            "up" => vec![KeyCode::Up],
            "left" => vec![KeyCode::Left],
            "right" => vec![KeyCode::Right],
            "enter" => vec![KeyCode::Enter],
            "tab" => vec![KeyCode::Tab],
            "btab" => vec![KeyCode::BackTab],
            "esc" => vec![KeyCode::Esc],
            "pgdn" => vec![KeyCode::PageDown],
            "pgup" => vec![KeyCode::PageUp],
            "bs" => vec![KeyCode::Backspace],
            "$sample" => sample.chars().map(KeyCode::Char).collect(),
            t if t.starts_with('\'') => t[1..].chars().map(KeyCode::Char).collect(),
            t => t.chars().map(KeyCode::Char).collect(),
        };
        for c in codes {
            app.key(KeyEvent::new(c, KeyModifiers::NONE));
        }
    }
}

/// Each case: a name, terminal size and keys. The file holds the screen after each step.
const CASES: &[(&str, u16, u16, &[&str])] = &[
    ("start", 140, 40, &[""]),
    (
        "commands",
        140,
        40,
        &["down down", "enter", "tab down down down", "tab"],
    ),
    (
        "tree",
        140,
        40,
        &["t", "down down", "left", "right", "enter", "G"],
    ),
    ("detail", 140, 40, &["3", "down down down", "enter", "pgdn"]),
    ("filter", 140, 40, &["f 'zz", "bs bs", "esc"]),
    ("search", 140, 40, &["/ $sample", "enter", "down", "enter"]),
    ("code", 140, 40, &["2 down c", "pgdn"]),
    ("help", 140, 40, &["?"]),
    ("narrow", 90, 30, &["", "tab", "tab"]),
    // 7-2: the comparison
    ("impact", 140, 40, &["2", "down", "enter", "i G", "enter"]),
    (
        "history",
        140,
        40,
        &["r", "up up", "enter", "r g b", "r G h"],
    ),
    ("toggle", 140, 40, &["d", "d", "[", "]"]),
    ("change", 140, 40, &["2 G enter", "3 pgdn"]),
];

fn record(fixture: &str, cases: &[(&str, u16, u16, &[&str])]) {
    let atlas = load(fixture);
    record_with(&atlas, fixture, cases, false);
    // as `repo-atlas tui` runs: comparisons made on a worker thread, each step's screen taken
    // once the last one asked for is shown. The screens must be the same.
    if std::env::var_os("UPDATE_SCREENS").is_none() {
        record_with(&atlas, fixture, cases, true);
    }
}

fn record_with(
    atlas: &Atlas,
    fixture: &str,
    cases: &[(&str, u16, u16, &[&str])],
    background: bool,
) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/screens")
        .join(fixture);
    let update = std::env::var_os("UPDATE_SCREENS").is_some();
    let sample = atlas
        .ui
        .as_ref()
        .and_then(|u| u.samples.as_ref())
        .and_then(|s| s.first())
        .cloned()
        .unwrap_or_default();
    let mut failed = Vec::new();
    for &(name, w, h, steps) in cases {
        let mut app = App::new(atlas).expect("app");
        let mut out = String::new();
        std::thread::scope(|s| {
            let done = background.then(|| {
                let (tx, done) = worker(s, app.engine.clone());
                app.worker = Some(tx);
                done
            });
            for step in steps {
                press(&mut app, step, &sample);
                if let Some(done) = &done {
                    while app.pending.is_some() {
                        app.apply(done.recv().expect("worker"));
                    }
                }
                out.push_str(&format!("── keys: {step}\n"));
                out.push_str(&screen(&mut app, w, h));
            }
            app.worker = None;
        });
        let path = dir.join(format!("{name}.txt"));
        if update {
            std::fs::create_dir_all(&dir).expect("dir");
            std::fs::write(&path, &out).expect("write");
            continue;
        }
        let want = std::fs::read_to_string(&path).unwrap_or_default();
        if want != out {
            failed.push(name);
            if failed.len() == 1 {
                assert_eq!(want, out, "{fixture}/{name} (worker: {background})");
            }
        }
    }
    assert!(failed.is_empty(), "{fixture}: {failed:?}");
}

#[test]
fn strata() {
    record("strata", CASES);
}

#[test]
fn synth_small() {
    record("synth-small", CASES);
}

#[test]
fn extract_mini() {
    record("extract-mini", CASES);
}

#[test]
fn extract_svc() {
    record("extract-svc", CASES);
}

/// While a comparison is being made the old screen stays with a mark in the header; a result for
/// a range asked for before the last one is not shown.
#[test]
fn pending_comparison() {
    let atlas = load("synth-small");
    let mut sync = App::new(&atlas).expect("app");
    press(&mut sync, "[ [", "");
    let want = screen(&mut sync, 140, 40);

    let mut app = App::new(&atlas).expect("app");
    let before = screen(&mut app, 140, 40);
    let (tx, jobs) = std::sync::mpsc::channel();
    app.worker = Some(tx);
    press(&mut app, "[ [", "");
    let reqs: Vec<_> = jobs
        .try_iter()
        .filter_map(|j| match j {
            Job::Compute(r) => Some(r),
            Job::Free(_) => None,
        })
        .collect();
    assert_eq!(reqs.len(), 2);
    let busy = screen(&mut app, 140, 40);
    let head = busy.lines().next().unwrap();
    assert!(head.contains("계산 중"), "{head}");
    // apart from the header the old comparison stays on screen
    assert_eq!(
        busy.lines().skip(1).collect::<Vec<_>>(),
        before.lines().skip(1).collect::<Vec<_>>()
    );
    assert!(
        !app.apply(compute(&app.engine, reqs[0])),
        "stale result shown"
    );
    assert!(app.pending.is_some());
    assert!(app.apply(compute(&app.engine, reqs[1])));
    assert_eq!(app.pending, None);
    assert_eq!(screen(&mut app, 140, 40), want);
}
