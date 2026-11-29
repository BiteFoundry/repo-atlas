//! The screens the app draws for key lists, against text files in tests/screens/.
//! `UPDATE_SCREENS=1 cargo test -p atlas-tui` writes the files again; review them with git diff.

use atlas_model::Atlas;
use atlas_tui::{App, Job, Request, compute, compute_until, screen, worker};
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

/// C1-3: C++ data (`repo.lang` = cpp): targets for crates, C/C++ highlighting, long C++ names at
/// the smallest and a large terminal as well.
const CPP_CASES: &[(&str, u16, u16, &[&str])] = &[
    (
        "small",
        80,
        24,
        &[
            "",
            "t right down right down right down right",
            "down down",
            "c",
            "esc / 'LruCache enter",
            "enter 3",
        ],
    ),
    (
        "large",
        160,
        50,
        &[
            "",
            "t right down right down right down right down right",
            "/ 'run_workload enter",
            "enter c",
            "esc 2 i",
        ],
    ),
];

#[test]
fn cpp_synth() {
    record("cpp-synth", CASES);
    record("cpp-synth", CPP_CASES);
}

/// 11-5: the state chart (`s`), only for data that has one. The chart's rows go: each transition
/// with its functions, then the bug path's steps (statechart-strata: Crash is the 11th row, the
/// function Replicator::repair_range the 4th from the end).
const CHART_CASES: &[(&str, u16, u16, &[&str])] = &[
    ("start", 140, 40, &[""]),
    ("help", 140, 40, &["?"]),
    (
        "chart",
        140,
        40,
        &["s", "down down down down", "pgdn", "G", "esc"],
    ),
    (
        "chart-go",
        140,
        40,
        &[
            "s enter",
            "3",
            "s",
            "down down down down down down down down down down enter",
            "esc",
        ],
    ),
    (
        "chart-off",
        140,
        40,
        &["s G up up up up enter", "s enter", "s x esc"],
    ),
    ("chart-narrow", 90, 30, &["s", "G"]),
];

#[test]
fn statechart_strata() {
    record("statechart-strata", CHART_CASES);
}

/// Without a state chart the key does nothing and the key line and the help stay as they were.
#[test]
fn no_chart_without_statechart() {
    for fixture in [
        "strata",
        "synth-small",
        "extract-mini",
        "extract-svc",
        "cpp-synth",
    ] {
        let atlas = load(fixture);
        let mut app = App::new(&atlas).expect("app");
        let before = screen(&mut app, 140, 40);
        press(&mut app, "s", "");
        assert_eq!(screen(&mut app, 140, 40), before, "{fixture}");
        assert!(app.chart_picks().is_empty());
    }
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

/// A link of the function panel or the impact pane by what it leads to.
fn link_text(app: &App<'_>, l: Option<atlas_tui::Link<'_>>) -> String {
    let commands = &app.view().snapshot.commands;
    match l {
        Some(atlas_tui::Link::Command(c)) => format!("command {}", commands[c].id),
        Some(atlas_tui::Link::Impact(c, via)) => format!("impact {} {via}", commands[c].id),
        l => format!("{l:?}"),
    }
}

/// The impact pane's link at `i`.
fn cursors_at(app: &App<'_>, i: usize) -> String {
    link_text(app, app.impact_links().get(i).copied())
}

/// The command under the command list's cursor, the tree row's function, the inspected function,
/// the function panel's link and the impact pane's link.
fn cursors(app: &App<'_>) -> [String; 5] {
    let list = app.visible_commands()[app.cmds.cursor];
    [
        app.view().snapshot.commands[list].id.clone(),
        app.rows[app.tree.cursor].id.to_string(),
        app.inspected.to_string(),
        link_text(app, app.links().get(app.detail.cursor).copied()),
        cursors_at(app, app.impact.cursor),
    ]
}

/// Cursors moved while a comparison is being made stay where the user put them when it is shown:
/// the command list, the tree with a row opened by hand, the function panel, the impact pane.
/// Without moves they go where the comparison made at once puts them.
#[test]
fn moves_while_computing() {
    // the impact pane starts at its top for a new comparison unless its cursor was moved
    let cases = [
        (
            "synth-small",
            "[",
            "down down t down down right down tab down",
            4,
        ),
        ("strata", "[", "down t down down tab down down", 4),
    ];
    let mut cases: Vec<(&str, &str, String, usize)> = (cases.iter())
        .map(|&(f, k, m, n)| (f, k, m.to_string(), n))
        .collect();
    // in the impact pane: a link below the top that both comparisons have (the new one starts two
    // commits earlier)
    let mut found = 0;
    let wider = "r up up b";
    // (extract-mini has one commit)
    for fixture in ["synth-small", "strata"] {
        let atlas = load(fixture);
        let app = App::new(&atlas).expect("app");
        let mut sync = App::new(&atlas).expect("app");
        press(&mut sync, wider, "");
        let id = |a: &App<'_>, i: usize| cursors_at(a, i);
        let new: Vec<String> = (0..sync.impact_links().len())
            .map(|i| id(&sync, i))
            .collect();
        let at = (1..app.impact_links().len()).find(|&i| new.contains(&id(&app, i)));
        if let Some(i) = at {
            found += 1;
            cases.push((fixture, wider, format!("2{}", " down".repeat(i)), 5));
        }
    }
    assert!(found > 0, "no impact link to keep");
    for (fixture, keys, moves, n) in cases {
        let moves = moves.as_str();
        let atlas = load(fixture);
        let mut sync = App::new(&atlas).expect("app");
        press(&mut sync, keys, "");

        let mut app = App::new(&atlas).expect("app");
        let (tx, jobs) = std::sync::mpsc::channel();
        app.worker = Some(tx);
        press(&mut app, keys, "");
        let still = cursors(&app);
        press(&mut app, moves, "");
        let before = cursors(&app);
        let Some(Job::Compute(req)) = jobs.try_iter().next() else {
            panic!("{fixture}: no request");
        };
        assert!(app.apply(compute(&app.engine, req)));
        assert_eq!(cursors(&app)[..n], before[..n], "{fixture}: {moves}");
        assert_ne!(before, still, "{fixture}: {moves} moved nothing");

        // the same without moves
        let mut app = App::new(&atlas).expect("app");
        let (tx, jobs) = std::sync::mpsc::channel();
        app.worker = Some(tx);
        press(&mut app, keys, "");
        assert_eq!(cursors(&app), still);
        let Some(Job::Compute(req)) = jobs.try_iter().next() else {
            panic!("{fixture}: no request");
        };
        assert!(app.apply(compute(&app.engine, req)));
        assert_eq!(cursors(&app), cursors(&sync), "{fixture}");
        assert_eq!(screen(&mut app, 140, 40), screen(&mut sync, 140, 40));
    }
}

/// The work left for while no key waits (`App::idle`: the search index, the history's verdicts)
/// changes no screen, done whole, cut short or not at all before the keys.
#[test]
fn idle_work_keeps_screens() {
    for fixture in ["synth-small", "strata", "cpp-synth"] {
        let atlas = load(fixture);
        let sample = (atlas.ui.as_ref())
            .and_then(|u| u.samples.as_ref())
            .and_then(|s| s.first())
            .cloned()
            .unwrap_or_else(|| "handler".into());
        let shown = |idle: Option<usize>| {
            let mut app = App::new(&atlas).expect("app");
            let mut out = screen(&mut app, 140, 40);
            match idle {
                Some(n) => {
                    for _ in 0..n {
                        app.idle();
                    }
                }
                None => while !app.idle() {},
            }
            for keys in ["/ $sample enter", "down", "esc r", "esc [ / $sample enter"] {
                press(&mut app, keys, &sample);
                out.push_str(&screen(&mut app, 140, 40));
            }
            out
        };
        let none = shown(Some(0));
        assert_eq!(shown(None), none, "{fixture}: all idle work first");
        assert_eq!(shown(Some(1)), none, "{fixture}: one idle step first");
    }
}

/// With helpers (`atlas_tui::helpers`) the search index of each snapshot put on screen and the
/// history's verdicts are made on other threads: the screens are the same, whether a search, the
/// history or another snapshot comes before they are in or after.
#[test]
fn helpers_keep_screens() {
    for fixture in ["synth-small", "strata", "cpp-synth"] {
        let atlas = load(fixture);
        let sample = (atlas.ui.as_ref())
            .and_then(|u| u.samples.as_ref())
            .and_then(|s| s.first())
            .cloned()
            .unwrap_or_else(|| "handler".into());
        let keys = [
            "/ $sample enter",
            "down",
            "esc r",
            "esc [ / $sample enter",
            "esc [ [ ] / $sample enter",
            "esc r",
        ];
        let shown = |helpers: bool, idle: bool| {
            std::thread::scope(|s| {
                let mut app = if helpers {
                    App::with_helpers(&atlas, |e| atlas_tui::helpers(s, e))
                } else {
                    App::new(&atlas)
                }
                .expect("app");
                let mut out = screen(&mut app, 140, 40);
                if idle {
                    while !app.idle() {}
                }
                for k in keys {
                    press(&mut app, k, &sample);
                    out.push_str(&screen(&mut app, 140, 40));
                }
                // the helpers end with their senders, and the scope waits for them
                app.helpers = None;
                out
            })
        };
        let none = shown(false, false);
        assert_eq!(shown(true, false), none, "{fixture}: helpers, keys at once");
        assert_eq!(
            shown(true, true),
            none,
            "{fixture}: helpers, idle work first"
        );
    }
}

/// A comparison asked for after another one stops that one between its steps.
#[test]
fn newer_request_stops_older() {
    let atlas = load("synth-small");
    let app = App::new(&atlas).expect("app");
    let head = app.engine.history().len() - 1;
    let req = Request {
        seq: 1,
        on: true,
        base: 0,
        head,
        command: Some(app.command().id.as_str()),
    };
    let asked = std::cell::Cell::new(0);
    let stop_at = |n: usize| {
        asked.set(0);
        let stop = || {
            asked.set(asked.get() + 1);
            asked.get() > n
        };
        compute_until(&app.engine, req, &stop).is_some()
    };
    assert!(stop_at(usize::MAX));
    let steps = asked.get();
    assert_eq!(steps, 4);
    for n in 0..steps {
        assert!(!stop_at(n), "stopped after step {n}");
        assert_eq!(asked.get(), n + 1);
    }

    // with the worker: three requests at once, one result, for the last
    let mut app = App::new(&atlas).expect("app");
    let mut sync = App::new(&atlas).expect("app");
    press(&mut sync, "[ [ [", "");
    std::thread::scope(|s| {
        let (tx, done) = worker(s, app.engine.clone());
        app.worker = Some(tx);
        press(&mut app, "[ [ [", "");
        let r = done.recv().expect("result");
        assert_eq!(r.req.seq, 3);
        assert!(app.apply(r));
        app.worker = None;
        assert!(done.recv().is_err(), "a result for an older request");
    });
    assert_eq!(screen(&mut app, 140, 40), screen(&mut sync, 140, 40));
}

/// 12-1: a method of a trait from outside the workspace (`libTrait`) and what only it reaches:
/// the function panel says library code calls them instead of only that no command reaches them.
#[test]
fn library_called_functions() {
    let mut d: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(root().join("fixtures/strata/atlas-data.json")).expect("fixture"),
    )
    .expect("json");
    let base = &mut d["base"];
    let f = |id: &str, name: &str| {
        serde_json::json!({"id": id, "crate": "strata-api", "name": name, "file": "crates/x/src/fmt.rs",
            "line": 1, "code": "fn x() {}", "hash": "0"})
    };
    let mut fmt = f("obj_fmt", "ObjectKey::fmt");
    fmt["libTrait"] = serde_json::json!("core::fmt::Display");
    let fs = base["functions"].as_array_mut().expect("functions");
    fs.extend([fmt, f("show", "show"), f("orphan", "orphan")]);
    let es = base["edges"].as_array_mut().expect("edges");
    es.push(serde_json::json!({"from": "obj_fmt", "to": "show", "kind": "call"}));
    let atlas = Atlas::from_value(d).expect("atlas");
    let mut app = App::new(&atlas).expect("app");
    let mut shown = |id: &'static str| {
        app.inspect_link(id);
        screen(&mut app, 200, 60)
    };
    let s = shown("obj_fmt");
    assert!(
        s.contains("라이브러리가 부르는 구현: core::fmt::Display"),
        "{s}"
    );
    assert!(s.contains("저장소 밖 trait의 구현이라"), "{s}");
    assert!(s.contains("없음. 라이브러리 코드가 부릅니다."), "{s}");
    let s = shown("show");
    assert!(s.contains("라이브러리가 부르는 구현에서"), "{s}");
    let s = shown("orphan");
    assert!(
        s.contains("어느 외부 커맨드에서도 호출 경로가 없습니다."),
        "{s}"
    );
    assert!(s.contains("테스트나 예제에서만 쓸 수 있습니다."), "{s}");
    assert!(
        s.contains("없음. 공개 그래프 안에 호출자가 없습니다."),
        "{s}"
    );
    assert!(!s.contains("외부 커맨드의 핸들러입니다."), "{s}");
    assert!(!s.contains("라이브러리"), "{s}");
}
