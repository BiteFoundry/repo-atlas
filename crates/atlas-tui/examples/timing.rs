//! Times the terminal app on a large atlas: loading, the first screen, the work left for while no
//! key waits ([`App::idle`]: the search index, the history's verdicts), and each key with its
//! redraw (drawn to memory, as a terminal of the given size would show it). The helpers start
//! with the app as in `repo-atlas tui`; with FIRST_SEARCH set, `/handler` and Enter
//! come right after it.
//!
//! Keys that change the comparison are sent to a worker thread as `repo-atlas tui` does: for them
//! "key" is the key and the redraw that shows "계산 중", "shown" the time from the key until the
//! result is on screen, and "apply" the app thread's part of that (taking the result and the
//! redraw), which is when the screen does not answer keys.
//!
//! Then, from one comparison, rounds of: one `[`, one change straight to where three `[` end
//! (history Enter), three `[` at once, three `[` 150 ms apart; the steps of one comparison
//! ([`compute_until`]); and cursors moved while a comparison is being made. Data with fewer than
//! four snapshots skips the rounds; with one snapshot the steps are those of that snapshot alone
//! and `d` (which makes it again) stands in for `[` when the cursors are moved.
//! usage: cargo run --release -p atlas-tui --example timing -- <atlas-data.json> [width height]
use atlas_model::Atlas;
use atlas_tui::{App, Focus, Ready, Request, compute_until, helpers, screen, worker};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn max(v: &[f64]) -> f64 {
    v.iter().cloned().fold(0.0, f64::max)
}

fn median(v: &[f64]) -> f64 {
    let mut v = v.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    v[v.len() / 2]
}

/// Waits for the comparison asked for and draws it: ms of the app thread's part.
fn wait<'a>(app: &mut App<'a>, done: &Receiver<Ready<'a>>, w: u16, h: u16) -> f64 {
    while app.pending.is_some() {
        let r = done.recv().expect("worker");
        let t = Instant::now();
        if app.apply(r) {
            screen(app, w, h);
            return ms(t);
        }
    }
    0.0
}

/// Back to the comparison of commit `h0` with the one before it.
fn reset<'a>(app: &mut App<'a>, done: &Receiver<Ready<'a>>, h0: usize, (w, h): (u16, u16)) {
    app.choose_commit(h0);
    wait(app, done, w, h);
}

/// Sends keys `gap` apart, each drawn, and waits for the result: ms from the first and from the
/// last key until it is on screen.
fn change<'a>(
    app: &mut App<'a>,
    done: &Receiver<Ready<'a>>,
    keys: &[KeyCode],
    gap: Duration,
    (w, h): (u16, u16),
) -> (f64, f64, f64) {
    let (mut first, mut last) = (None, Instant::now());
    for (i, &c) in keys.iter().enumerate() {
        if i > 0 {
            std::thread::sleep(gap);
        }
        let t = Instant::now();
        app.key(KeyEvent::new(c, KeyModifiers::NONE));
        screen(app, w, h);
        if app.pending.is_some() {
            first.get_or_insert(t);
            last = t;
        }
    }
    let a = wait(app, done, w, h);
    (first.map_or(0.0, ms), ms(last), a)
}

/// The command under the command list's cursor, the tree row's function, the function panel's
/// link.
fn cursors(app: &App<'_>) -> (String, String, String) {
    let list = app.visible_commands()[app.cmds.cursor];
    (
        app.view().snapshot.commands[list].id.clone(),
        app.rows
            .get(app.tree.cursor)
            .map_or("", |r| r.id)
            .to_string(),
        format!("{:?}", app.links().get(app.detail.cursor)),
    )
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
    let script = key_script();
    std::thread::scope(|s| {
        // the worker and the helpers end when their senders are dropped and the scope waits for
        // them, so a panic here with the senders still in the app would leave the program waiting
        // for ever
        // as `repo-atlas tui` does: the helpers start with the app
        let t = Instant::now();
        let mut app = App::with_helpers(&atlas, |e| helpers(s, e)).expect("app");
        let new = ms(t);
        let run = catch_unwind(AssertUnwindSafe(|| {
            let t = Instant::now();
            screen(&mut app, w, h);
            let first = ms(t);
            println!(
                "read+parse {load:.0} ms, app {new:.0} ms, first draw {first:.0} ms, total {:.0} ms",
                ms(t0)
            );
            if std::env::var_os("FIRST_SEARCH").is_some() {
                first_search(&mut app, (w, h));
            }
            // as `repo-atlas tui` does until the first key comes
            let t = Instant::now();
            while !app.idle() {
                if app.waiting() {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            println!(
                "idle after the first draw (search index, verdicts) {:.0} ms",
                ms(t)
            );
            let (tx, done) = worker(s, app.engine.clone());
            app.worker = Some(tx);
            measure(&mut app, &done, script, (w, h))
        }));
        app.worker = None;
        app.helpers = None;
        if let Err(p) = run {
            resume_unwind(p);
        }
        println!("tree rows {}", app.rows.len());
    });
}

fn key_script() -> Vec<(&'static str, Vec<KeyCode>)> {
    vec![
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
    ]
}

/// With FIRST_SEARCH set: `/handler` and Enter as soon as the first screen is drawn, each key
/// drawn, while the helpers may still be making the search index; then Esc.
fn first_search(app: &mut App<'_>, (w, h): (u16, u16)) {
    let k = |c| KeyEvent::new(c, KeyModifiers::NONE);
    let t = Instant::now();
    for c in "/handler".chars() {
        app.key(k(KeyCode::Char(c)));
        screen(app, w, h);
    }
    let typed = ms(t);
    let t = Instant::now();
    app.key(k(KeyCode::Enter));
    screen(app, w, h);
    println!(
        "search right after the first draw: /handler {typed:.1} ms, enter {:.1} ms",
        ms(t)
    );
    app.key(k(KeyCode::Esc));
    screen(app, w, h);
}

/// The key list, then the rounds, the steps of one comparison and the cursors, with the worker.
fn measure<'a>(
    app: &mut App<'a>,
    done: &Receiver<Ready<'a>>,
    script: Vec<(&str, Vec<KeyCode>)>,
    size: (u16, u16),
) {
    measure_keys(app, done, script, size);
    measure_largest(app, size);

    // rounds from the same comparison: three `[` back from it need four snapshots
    let last = app.engine.history().len() - 1;
    let h0 = app.target().2.max(4).min(last);
    if h0 >= 3 {
        rounds(app, done, h0, size);
    } else {
        println!(
            "rounds: skipped, {} snapshot(s) (three [ from one comparison need 4)",
            last + 1
        );
    }

    measure_steps(app, h0);
    measure_cursors(app, done, h0, size);
}

fn measure_keys<'a>(
    app: &mut App<'a>,
    done: &Receiver<Ready<'a>>,
    script: Vec<(&str, Vec<KeyCode>)>,
    size: (u16, u16),
) {
    let (w, h) = size;
    let k = |c| KeyEvent::new(c, KeyModifiers::NONE);
    let mut all = Vec::new();
    let (mut shown, mut apply) = (Vec::new(), Vec::new());
    for (name, keys) in script {
        let mut times = Vec::new();
        let mut start = None;
        for c in keys {
            let t = Instant::now();
            app.key(k(c));
            screen(app, w, h);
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
                    screen(app, w, h);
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
}

fn measure_largest(app: &mut App<'_>, (w, h): (u16, u16)) {
    let k = |c| KeyEvent::new(c, KeyModifiers::NONE);
    // the command that reaches the most functions: choosing it builds the largest tree
    let big = (0..app.stats.len())
        .max_by_key(|&i| app.stats[i].0)
        .expect("commands");
    app.filter.clear();
    app.focus = Focus::Commands;
    app.cmds.cursor = app
        .visible_commands()
        .iter()
        .position(|&i| i == big)
        .unwrap_or(0);
    let mut times = Vec::new();
    for c in [
        KeyCode::Enter,
        KeyCode::Char('G'),
        KeyCode::PageUp,
        KeyCode::Home,
    ] {
        let t = Instant::now();
        app.key(k(c));
        screen(app, w, h);
        times.push(ms(t));
    }
    println!(
        "largest command {} ({} functions, {} tree rows): enter {:.1} ms, end {:.1} ms, \
         pgup {:.1} ms, home {:.1} ms",
        app.command().id,
        app.stats[big].0,
        app.rows.len(),
        times[0],
        times[1],
        times[2],
        times[3]
    );
}

fn measure_steps(app: &App<'_>, h0: usize) {
    // the steps of one comparison (one snapshot alone when there is no other): `stop` is asked
    // between them
    let (on, base, head) = match h0 {
        0 => (false, 0, 0),
        1 => (true, 0, 1),
        _ => (true, h0 - 2, h0 - 1),
    };
    let names: &[&str] = if on {
        &["merged", "diff", "stats", "crates"]
    } else {
        &["view", "stats", "crates"]
    };
    for _ in 0..3 {
        let req = Request {
            seq: 0,
            on,
            base,
            head,
            command: Some(app.command().id.as_str()),
        };
        let marks = RefCell::new(vec![Instant::now()]);
        let stop = || {
            marks.borrow_mut().push(Instant::now());
            false
        };
        let ready = compute_until(&app.engine, req, &stop);
        let t = marks.into_inner();
        let mut line = String::from("steps:");
        for (i, n) in names.iter().enumerate() {
            let d = t[i + 1].duration_since(t[i]).as_secs_f64() * 1000.0;
            line.push_str(&format!(" {n} {d:.0} ms,"));
        }
        let end = ms(t[names.len()]);
        println!("{line} shortest {end:.0} ms, total {:.0} ms", ms(t[0]));
        drop(ready);
    }
}

fn measure_cursors<'a>(
    app: &mut App<'a>,
    done: &Receiver<Ready<'a>>,
    h0: usize,
    (w, h): (u16, u16),
) {
    let k = |c| KeyEvent::new(c, KeyModifiers::NONE);
    // cursors moved while a comparison is being made stay where they were put. The filter
    // above can match no command of a real repository: back to the whole list first. With one
    // snapshot `d` makes that snapshot again (there is nothing to compare it with)
    app.filter.clear();
    app.cmds.cursor = 0;
    app.choose_commit(h0);
    wait(app, done, w, h);
    let again = k(KeyCode::Char(if h0 > 0 { '[' } else { 'd' }));
    app.focus = Focus::Commands;
    app.key(again);
    for c in [KeyCode::Down, KeyCode::Down, KeyCode::Down] {
        app.key(k(c));
    }
    let want = cursors(app);
    wait(app, done, w, h);
    println!("moved command list: kept {}", cursors(app).0 == want.0);
    app.focus = Focus::Tree;
    app.key(again);
    for c in [KeyCode::Down, KeyCode::Down, KeyCode::Right, KeyCode::Down] {
        app.key(k(c));
    }
    let want = cursors(app);
    wait(app, done, w, h);
    println!("moved tree: kept {}", cursors(app).1 == want.1);
    app.focus = Focus::Detail;
    app.key(again);
    app.key(k(KeyCode::Down));
    let want = cursors(app);
    wait(app, done, w, h);
    println!("moved function panel: kept {}", cursors(app).2 == want.2);
}

/// From the comparison of commit `h0` with the one before it: one `[`, one change straight to where
/// three end, three at once, three 150 ms apart.
fn rounds<'a>(app: &mut App<'a>, done: &Receiver<Ready<'a>>, h0: usize, size: (u16, u16)) {
    let k = |c| KeyEvent::new(c, KeyModifiers::NONE);
    let none = Duration::ZERO;
    let (mut one, mut jump, mut three, mut spaced, mut spaced_last, mut ap) =
        (vec![], vec![], vec![], vec![], vec![], vec![]);
    let rounds: usize = std::env::var("ROUNDS").map_or(5, |s| s.parse().expect("ROUNDS"));
    for round in 1..=rounds {
        reset(app, done, h0, size);
        let (a, _, x) = change(app, done, &[KeyCode::Char('[')], none, size);
        reset(app, done, h0, size);
        let hist = [KeyCode::Char('r'), KeyCode::Up, KeyCode::Up, KeyCode::Up];
        for c in hist {
            app.key(k(c));
        }
        let (b, _, y) = change(app, done, &[KeyCode::Enter], none, size);
        reset(app, done, h0, size);
        let (c, _, z) = change(app, done, &[KeyCode::Char('['); 3], none, size);
        reset(app, done, h0, size);
        let gap = Duration::from_millis(150);
        let (d, e, u) = change(app, done, &[KeyCode::Char('['); 3], gap, size);
        println!(
            "round {round}: [ {a:.0} ms, jump to [[[ {b:.0} ms, [ [ [ {c:.0} ms, \
             [ [ [ 150 ms apart {d:.0} ms ({e:.0} ms after the last)"
        );
        one.push(a);
        jump.push(b);
        three.push(c);
        spaced.push(d);
        spaced_last.push(e);
        ap.extend([x, y, z, u]);
    }
    println!(
        "median: [ {:.0} ms, jump {:.0} ms, [ [ [ {:.0} ms ({:.2}x of [, {:.2}x of jump), \
         spaced {:.0} ms ({:.0} ms after the last), apply+draw max {:.1} ms",
        median(&one),
        median(&jump),
        median(&three),
        median(&three) / median(&one),
        median(&three) / median(&jump),
        median(&spaced),
        median(&spaced_last),
        max(&ap)
    );
}
