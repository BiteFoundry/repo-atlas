//! Times the terminal app's command list on real data: opening, moving down through every
//! command and choosing each, the group headings the list shows, filtering, and switching the
//! middle and side views, each key with its redraw at the given size. With an output folder the
//! screens after each step are written there as text (one file per step) to look at by eye.
//! usage: cargo run --release -p atlas-tui --example cmdlist -- <atlas-data.json> [width height [out-dir]]
use atlas_model::Atlas;
use atlas_tui::{App, Focus, screen};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::BTreeSet;
use std::time::Instant;

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn stats(v: &[f64]) -> String {
    let mut v = v.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    format!(
        "{} keys, median {:.2} ms, max {:.2} ms",
        v.len(),
        v[v.len() / 2],
        v[v.len() - 1]
    )
}

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("atlas-data.json");
    let w: u16 = args.next().map_or(200, |s| s.parse().expect("width"));
    let h: u16 = args.next().map_or(50, |s| s.parse().expect("height"));
    let out = args.next();
    let save = |name: &str, s: &str| {
        if let Some(d) = &out {
            std::fs::create_dir_all(d).expect("out dir");
            std::fs::write(format!("{d}/{w}x{h}-{name}.txt"), s).expect("write screen");
        }
    };
    let t0 = Instant::now();
    let text = std::fs::read_to_string(&path).expect("read");
    let atlas = Atlas::from_json(&text).expect("atlas");
    let load = ms(t0);
    let t = Instant::now();
    let mut app = App::new(&atlas).expect("app");
    let new = ms(t);
    let t = Instant::now();
    let first = screen(&mut app, w, h);
    let draw = ms(t);
    println!(
        "open: read+parse {load:.0} ms, app {new:.0} ms, first draw {draw:.1} ms, total {:.0} ms",
        ms(t0)
    );
    save("start", &first);

    let key = |app: &mut App, c: KeyCode| -> (f64, String) {
        let t = Instant::now();
        app.key(KeyEvent::new(c, KeyModifiers::NONE));
        let s = screen(app, w, h);
        (ms(t), s)
    };
    let visible = app.visible_commands();
    let n = visible.len();
    let mut every = browse(&mut app, &visible, &first, &key, &save);
    every.extend(choose(&mut app, n, &key, &save));
    every.extend(filter(&mut app, &key, &save));
    every.extend(views(&mut app, &key, &save));
    println!("every key: {}", stats(&every));
}

fn browse(
    app: &mut App<'_>,
    vis: &[usize],
    first: &str,
    key: &impl Fn(&mut App<'_>, KeyCode) -> (f64, String),
    save: &impl Fn(&str, &str),
) -> Vec<f64> {
    let n = vis.len();
    let all = app.view().snapshot.commands.len();
    let mut groups: Vec<(String, usize)> = Vec::new();
    for &i in vis {
        let g = &app.view().snapshot.commands[i].group;
        match groups.iter_mut().find(|(x, _)| x == g) {
            Some((_, k)) => *k += 1,
            None => groups.push((g.clone(), 1)),
        }
    }
    println!("commands {n} of {all}, groups in list order: {groups:?}");

    // down through the whole list; the group headings seen on the screen on the way
    app.focus = Focus::Commands;
    let mut seen = BTreeSet::new();
    let heading = |s: &str, seen: &mut BTreeSet<String>| {
        for (g, k) in &groups {
            let want = format!("{g}  {k}");
            if s.lines().any(|l| l.contains(&want)) {
                seen.insert(g.clone());
            }
        }
    };
    heading(first, &mut seen);
    let mut down = Vec::new();
    let mut at_group: Vec<(String, usize)> = Vec::new();
    for step in 1..n {
        let (d, s) = key(app, KeyCode::Down);
        down.push(d);
        heading(&s, &mut seen);
        let c = &app.view().snapshot.commands[app.visible_commands()[app.cmds.cursor]];
        if at_group.last().is_none_or(|(g, _)| *g != c.group) {
            at_group.push((c.group.clone(), step));
            save(&format!("down-{}", c.group.replace(' ', "_")), &s);
        }
    }
    println!("down through the list: {}", stats(&down));
    println!(
        "headings seen on screen: {} of {} {:?}",
        seen.len(),
        groups.len(),
        seen
    );
    let (d, s) = key(app, KeyCode::Home);
    println!("home {d:.2} ms");
    save("home", &s);
    let (d, s) = key(app, KeyCode::End);
    println!("end {d:.2} ms");
    save("end", &s);
    let mut pg = Vec::new();
    for _ in 0..5 {
        pg.push(key(app, KeyCode::PageUp).0);
    }
    for _ in 0..5 {
        pg.push(key(app, KeyCode::PageDown).0);
    }
    println!("page up/down: {}", stats(&pg));
    down.extend(pg);
    down
}

fn choose(
    app: &mut App<'_>,
    n: usize,
    key: &impl Fn(&mut App<'_>, KeyCode) -> (f64, String),
    save: &impl Fn(&str, &str),
) -> Vec<f64> {
    // choose every command in turn (Enter builds its call tree), from the top
    key(app, KeyCode::Home);
    let mut enter = Vec::new();
    let mut slow = (0.0, String::new(), 0usize);
    let mut per_group: Vec<(String, Vec<f64>)> = Vec::new();
    for p in 0..n {
        app.focus = Focus::Commands;
        app.cmds.cursor = p;
        let (d, _) = key(app, KeyCode::Enter);
        enter.push(d);
        let c = app.command();
        if d > slow.0 {
            slow = (d, c.id.clone(), app.rows.len());
        }
        match per_group.iter_mut().find(|(g, _)| *g == c.group) {
            Some((_, v)) => v.push(d),
            None => per_group.push((c.group.clone(), vec![d])),
        }
    }
    println!("enter on each command: {}", stats(&enter));
    for (g, v) in &per_group {
        println!("  {g}: {}", stats(v));
    }
    println!(
        "  slowest {} ({:.2} ms, {} tree rows)",
        slow.1, slow.0, slow.2
    );

    // the MCP group: its first command chosen
    if let Some(p) = app
        .visible_commands()
        .iter()
        .position(|&i| app.view().snapshot.commands[i].group == "MCP")
    {
        app.focus = Focus::Commands;
        app.cmds.cursor = p;
        let (d, s) = key(app, KeyCode::Enter);
        println!("MCP first command {}: enter {d:.2} ms", app.command().id);
        save("mcp-first", &s);
    } else {
        println!("no MCP group");
    }
    // the longest command id chosen
    let long = (0..n)
        .max_by_key(|&p| {
            app.view().snapshot.commands[app.visible_commands()[p]]
                .id
                .len()
        })
        .expect("commands");
    app.focus = Focus::Commands;
    app.cmds.cursor = long;
    let (d, s) = key(app, KeyCode::Enter);
    println!("longest id {:?}: enter {d:.2} ms", app.command().id);
    save("longest", &s);
    enter
}

fn filter(
    app: &mut App<'_>,
    key: &impl Fn(&mut App<'_>, KeyCode) -> (f64, String),
    save: &impl Fn(&str, &str),
) -> Vec<f64> {
    // filter the list
    let mut ft = Vec::new();
    for c in [
        KeyCode::Char('f'),
        KeyCode::Char('m'),
        KeyCode::Char('c'),
        KeyCode::Char('p'),
    ] {
        ft.push(key(app, c).0);
    }
    let (d, s) = key(app, KeyCode::Enter);
    ft.push(d);
    println!(
        "filter 'mcp': {}, {} commands shown",
        stats(&ft),
        app.visible_commands().len()
    );
    save("filter-mcp", &s);
    let mut fc = Vec::new();
    for c in [KeyCode::Char('f'), KeyCode::Esc] {
        fc.push(key(app, c).0);
    }
    println!(
        "filter cleared: {}, {} commands shown",
        stats(&fc),
        app.visible_commands().len()
    );
    ft.extend(fc);
    ft
}

fn views(
    app: &mut App<'_>,
    key: &impl Fn(&mut App<'_>, KeyCode) -> (f64, String),
    save: &impl Fn(&str, &str),
) -> Vec<f64> {
    let views: &[(&str, &[KeyCode])] = &[
        ("tree focus (2)", &[KeyCode::Char('2')]),
        ("tree down", &[KeyCode::Down, KeyCode::Down, KeyCode::Down]),
        ("tree open", &[KeyCode::Right, KeyCode::Enter]),
        ("function panel (3)", &[KeyCode::Char('3')]),
        ("function panel down", &[KeyCode::Down, KeyCode::Down]),
        ("tab around", &[KeyCode::Tab, KeyCode::Tab, KeyCode::Tab]),
        ("impact (i)", &[KeyCode::Char('i')]),
        ("tree (t)", &[KeyCode::Char('t')]),
        ("code (c)", &[KeyCode::Char('c')]),
        ("code page", &[KeyCode::PageDown]),
        ("code close", &[KeyCode::Esc]),
        ("help (?)", &[KeyCode::Char('?')]),
        ("help close", &[KeyCode::Esc]),
        ("history (r)", &[KeyCode::Char('r')]),
        ("history close", &[KeyCode::Esc]),
        (
            "search /jira",
            &[
                KeyCode::Char('/'),
                KeyCode::Char('j'),
                KeyCode::Char('i'),
                KeyCode::Char('r'),
                KeyCode::Char('a'),
            ],
        ),
        ("search enter", &[KeyCode::Enter]),
        ("search down, open", &[KeyCode::Down, KeyCode::Enter]),
        ("commands (1)", &[KeyCode::Char('1')]),
    ];
    let mut vt = Vec::new();
    for (name, keys) in views {
        let mut t = Vec::new();
        let mut last = String::new();
        for &c in *keys {
            let (d, s) = key(app, c);
            t.push(d);
            last = s;
        }
        println!("{name:<24} {}", stats(&t));
        let file: String = name
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '_' })
            .collect();
        save(&format!("view-{file}"), &last);
        vt.extend(t);
    }
    println!("views: {}", stats(&vt));
    vt
}
