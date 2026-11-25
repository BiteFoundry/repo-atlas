//! The screens the app draws for key lists, against text files in tests/screens/.
//! `UPDATE_SCREENS=1 cargo test -p atlas-tui` writes the files again; review them with git diff.

use atlas_model::Atlas;
use atlas_tui::{App, screen};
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
        let mut app = App::new(&atlas).expect("app");
        let mut out = String::new();
        for step in steps {
            press(&mut app, step, &sample);
            out.push_str(&format!("── keys: {step}\n"));
            out.push_str(&screen(&mut app, w, h));
        }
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
                assert_eq!(want, out, "{fixture}/{name}");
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
