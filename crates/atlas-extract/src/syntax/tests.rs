use super::*;
use super::{attrs::kebab, patterns::idents};

#[test]
fn calls_conditions_and_arms() {
    let src = "fn f(x: u32) {\n    if x > 1 { g(Item { a: 1 }); } else { h(é, \"/v1\") }\n    match cmd.sub() {\n        Some((\"build\", m)) => b(m),\n        _ => {}\n    }\n}\n";
    let s = parse(src).expect("parse");
    let names: Vec<&str> = s.calls.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["g", "h", "sub", "b"]);
    assert_eq!(s.calls[0].arg_type.as_deref(), Some("Item"));
    assert_eq!(s.calls[0].at, Pos { line: 1, col: 15 });
    let labels: Vec<&str> = s.conds.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "[x > 1]",
            "[x > 1 아님]",
            "[cmd.sub() = Some((\"build\", m))]",
            "[cmd.sub() = _]"
        ]
    );
    assert_eq!(s.arms[0].pat_str.as_deref(), Some("build"));
    assert_eq!(
        s.strings,
        [
            (Pos { line: 1, col: 48 }, "/v1".to_string()),
            (Pos { line: 3, col: 14 }, "build".to_string())
        ]
    );
    assert_eq!(s.signatures[0].1, "fn f(x: u32)");
}

#[test]
fn route_attributes_and_trait_impls() {
    let src = "#[get(\"/a/{id}\")]\nasync fn a() {}\n#[route(\"/b\", method = \"GET\", method = \"POST\")]\nfn b() {}\n#[tonic::async_trait]\nimpl svc::Greeter for G {\n    async fn say_hi(&self) {}\n    async fn bye(&self) {}\n}\n";
    let s = parse(src).expect("parse");
    let r: Vec<(&str, Vec<&str>, Pos)> = s
        .attr_routes
        .iter()
        .map(|r| {
            (
                r.path.as_str(),
                r.verbs.iter().map(String::as_str).collect(),
                r.at,
            )
        })
        .collect();
    assert_eq!(
        r,
        [
            ("/a/{id}", vec!["GET"], Pos { line: 1, col: 9 }),
            ("/b", vec!["GET", "POST"], Pos { line: 3, col: 3 })
        ]
    );
    assert_eq!(s.attr_routes[0].attr_at, Pos { line: 0, col: 2 });
    let t = &s.trait_impls[0];
    assert_eq!(t.trait_at, Pos { line: 5, col: 10 });
    let names: Vec<&str> = t.methods.iter().map(|m| m.1.as_str()).collect();
    assert_eq!(names, ["say_hi", "bye"]);
    // the index gives an async_trait method the impl block's range: narrowed to the method
    let whole = Range {
        start: Pos { line: 4, col: 0 },
        end: Pos { line: 8, col: 1 },
    };
    let say_hi = Pos { line: 6, col: 13 };
    assert_eq!(
        s.narrow(say_hi, whole),
        Some(Range {
            start: Pos { line: 6, col: 4 },
            end: Pos { line: 6, col: 29 }
        })
    );
    // a function's own range stays
    let a = s.fn_items[0];
    assert_eq!(s.narrow(a.0, a.1), None);
    assert!(s.is_fn_at(Pos { line: 1, col: 9 }) && !s.is_fn_at(Pos { line: 0, col: 2 }));
}

#[test]
fn clipped_condition_preserves_negation_and_delimiters() {
    let long = "요".repeat(LABEL_MAX);
    for (input, suffix) in [
        (format!("[{long} 아님]"), "… 아님]"),
        (format!("[{long}]"), "…]"),
        (format!("{long}!"), "…"),
    ] {
        let clipped = clip(input.clone());
        assert_eq!(clipped.chars().count(), LABEL_MAX);
        assert!(clipped.ends_with(suffix));
        assert!(input.starts_with(clipped.strip_suffix(suffix).unwrap()));
    }
    let exact = format!(
        "[{} 아님]",
        "한".repeat(LABEL_MAX - "[ 아님]".chars().count())
    );
    assert_eq!(clip(exact.clone()), exact);
}

#[test]
fn loops_and_literal_durations() {
    let src = "fn f() {\n    let t = interval(Duration::from_secs(10 * 60));\n    loop {\n        sleep(std::time::Duration::from_millis(500));\n    }\n    while go() { sleep(Duration::new(2, 0)); }\n    sleep(Duration::from_secs(N));\n    sleep(Duration::from_secs_f64(0.5));\n    sleep(Duration::from_mins(1) * 2);\n}\n";
    let s = parse(src).expect("parse");
    let at = |line, col| Pos { line, col };
    assert_eq!(
        s.loops,
        [
            Range {
                start: at(2, 4),
                end: at(4, 5)
            },
            Range {
                start: at(5, 4),
                end: at(5, 46)
            }
        ]
    );
    let d: Vec<(Pos, u64)> = s.durations.iter().map(|(r, ms)| (r.start, *ms)).collect();
    // from_mins(1) on its own still has a length; `* 2` is what the caller passes
    assert_eq!(
        d,
        [
            (at(1, 21), 600_000),
            (at(3, 14), 500),
            (at(5, 23), 2_000),
            (at(8, 10), 60_000)
        ]
    );
}

#[test]
fn nested_patterns_calls_and_uses() {
    let src = "use a::{b::c as d, e};
fn f() {
    match x {
        A::B(N { c: v @ (C::D(_) | C::E { .. }), .. }) => {
            let y = g();
            h(y)?;
            Box::pin(k(y)).await
        }
        A::F(z) if z => {}
        A::G(w) => {
            let q = w.r()?;
            Ok(Self::Q(R { a: q, ..R::new(1) }))
        }
        A::H(w) => {
            log(w);
            Ok(run(w)?)
        }
    }
}
";
    let s = parse(src).expect("parse");
    let segs = |a: &Arm| -> Vec<Vec<String>> {
        a.alts
            .iter()
            .map(|alt| alt.iter().map(|p| p.segs.join("::")).collect())
            .collect()
    };
    assert_eq!(
        segs(&s.arms[0]),
        [vec!["A::B", "N", "C::D"], vec!["A::B", "N", "C::E"]]
    );
    assert_eq!(segs(&s.arms[1]), [vec!["A::F"]]);
    assert_eq!(s.arms[0].alts[0][2].at, Pos { line: 3, col: 28 });
    assert_eq!(s.arms[0].match_at, s.arms[1].match_at);
    let kinds = |a: &Arm| -> Vec<(u32, usize, StmtKind)> {
        a.stmts
            .iter()
            .map(|s| (s.range.start.line, s.heads.len(), s.kind.clone()))
            .collect()
    };
    let y = || StmtKind::Let(vec!["y".into()]);
    assert_eq!(
        kinds(&s.arms[0]),
        [
            (4, 1, y()),
            (5, 1, StmtKind::Dropped),
            (6, 2, StmtKind::Value)
        ]
    );
    // `Box::pin(k(y))`: the wrapper's name, then the call inside
    assert_eq!(
        s.arms[0].stmts[2].heads,
        [Pos { line: 6, col: 17 }, Pos { line: 6, col: 21 }]
    );
    assert!(s.arms[0].stmts[1].uses.contains(&"y".to_string()));
    let mut names = Vec::new();
    idents(
        quote::quote!(Ok(format!("{{x}} {n} {key:?} {0}", a.b))),
        &mut names,
    );
    assert_eq!(names, ["Ok", "format", "n", "key", "a", "b"]);
    assert_eq!(s.arms[0].binds, ["v"]);
    assert!(s.arms[1].stmts.is_empty());
    assert_eq!(s.arms[1].binds, ["z"]);
    // a value built with constructors is not a call; one around a call is
    let q = StmtKind::Let(vec!["q".into()]);
    assert_eq!(kinds(&s.arms[2]), [(10, 1, q), (11, 0, StmtKind::Value)]);
    assert_eq!(
        kinds(&s.arms[3]),
        [(14, 1, StmtKind::Dropped), (15, 2, StmtKind::Value)]
    );
    assert_eq!(
        s.uses,
        [
            (
                "d".to_string(),
                vec!["a".to_string(), "b".into(), "c".into()]
            ),
            ("e".to_string(), vec!["a".to_string(), "e".into()])
        ]
    );
}

#[test]
fn clap_holders() {
    let src = "#[derive(Parser)]\n#[command(name = \"app\", about = \"Runs the app\", version)]\nstruct Cli {\n    #[command(subcommand)]\n    command: Option<Box<Cmd>>,\n    #[command(flatten)]\n    global: Globals,\n}\n#[derive(clap::Subcommand)]\n#[command(rename_all = \"snake_case\")]\nenum Cmd {\n    #[command(visible_alias = \"s\")]\n    SetUp { #[command(subcommand)] action: Box<SetCmd>, x: u8 },\n    Pip(PipNs),\n    #[command(flatten)]\n    More(MoreCmd),\n}\n#[derive(Args)]\nstruct PipNs {\n    #[command(subcommand)]\n    command: PipCmd,\n}\n";
    let s = parse(src).expect("parse");
    let v: Vec<(&str, bool, Vec<&str>)> = s
        .variants
        .iter()
        .map(|v| {
            (
                v.name.as_str(),
                v.flatten,
                v.holds.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(
        v,
        [
            ("set_up", false, vec!["SetCmd"]),
            ("pip", false, vec!["PipNs"]),
            ("more", true, vec!["MoreCmd"]),
        ]
    );
    let t: Vec<String> = s
        .clap_types
        .iter()
        .map(|t| {
            format!(
                "{} {} {:?} {:?} {:?} {:?}",
                t.name, t.parser, t.cmd_name, t.about, t.subs, t.flats
            )
        })
        .collect();
    assert_eq!(
        t,
        [
            r#"Cli true Some("app") Some("Runs the app") ["Cmd"] ["Globals"]"#,
            r#"PipNs false None None ["PipCmd"] []"#,
        ]
    );
}

#[test]
fn builder_commands() {
    let src = "fn cli() -> Command {\n    let mut app = clap::Command::new(\"app\").about(\"The app\")\n        .subcommand(Command::new(\"remote\").subcommand(Command::new(\"add\").alias(\"a\")))\n        .subcommands(vec![db::command(), Command::new(\"ls\").name(\"list\")]);\n    app = app.subcommand(App::new(crate_name!()));\n    std::process::Command::new(\"git\").arg(\"x\");\n    app\n}\nfn run(m: &ArgMatches) {\n    if let Some(s) = m.subcommand_matches(\"remote\") {\n        a(s);\n    } else if let Some(_) = m.subcommand_matches(\"list\") {\n        b();\n        c();\n    }\n}\n";
    let s = parse(src).expect("parse");
    let names: Vec<(Option<&str>, Option<&str>, usize)> = s
        .builders
        .iter()
        .map(|b| (b.name.as_deref(), b.about.as_deref(), b.subs.len()))
        .collect();
    assert_eq!(
        names,
        [
            (Some("app"), Some("The app"), 4),
            (Some("list"), None, 0),
            (Some("remote"), None, 1),
            (Some("add"), None, 0),
            (None, None, 0),
        ]
    );
    let app = &s.builders[0];
    // the remote chain, db::command() (where `command` is written), the renamed `ls`, the
    // `crate_name!()` one added through the variable
    assert!(app.subs.contains(&BuilderSub::Here(s.builders[2].at)));
    assert!(
        app.subs
            .contains(&BuilderSub::Call(Pos { line: 3, col: 30 }))
    );
    assert!(app.subs.contains(&BuilderSub::Here(s.builders[1].at)));
    assert!(app.subs.contains(&BuilderSub::Here(s.builders[4].at)));
    let ifs: Vec<(&str, &str, Vec<String>, bool, u32)> = s
        .sub_ifs
        .iter()
        .map(|a| {
            (
                a.pat_str.as_deref().unwrap_or(""),
                a.scrutinee.as_str(),
                a.binds.clone(),
                a.inline,
                a.range.start.line,
            )
        })
        .collect();
    assert_eq!(
        ifs,
        [
            (
                "remote",
                "m.subcommand_matches(\"remote\")",
                vec!["s".to_string()],
                false,
                9
            ),
            (
                "list",
                "m.subcommand_matches(\"list\")",
                Vec::new(),
                true,
                11
            ),
        ]
    );
    assert_eq!(s.sub_ifs[0].match_at, s.sub_ifs[1].match_at);
}

#[test]
fn subcommands_and_exports() {
    let src = "#[derive(Subcommand)]\nenum Cmd {\n    /// Lists items. More.\n    ListAll,\n    #[command(name = \"rm\")]\n    Remove,\n}\n#[wasm_bindgen]\nimpl S {\n    #[wasm_bindgen(constructor)]\n    pub fn new() -> S { S }\n    #[wasm_bindgen(js_name = reachAll)]\n    pub fn reach_all(&self) {}\n    fn private(&self) {}\n}\n#[unsafe(no_mangle)]\npub extern \"C\" fn ffi() {}\n";
    let s = parse(src).expect("parse");
    let v: Vec<(&str, Option<&str>)> = s
        .variants
        .iter()
        .map(|v| (v.name.as_str(), v.doc.as_deref()))
        .collect();
    assert_eq!(v, [("list-all", Some("Lists items.")), ("rm", None)]);
    assert_eq!(kebab("GenerateJSONSchema"), "generate-json-schema");
    assert_eq!(kebab("Self_"), "self");
    assert_eq!(kebab("GenProto"), "gen-proto");
    assert_eq!(kebab("UpdateShell"), "update-shell");
    assert_eq!(renamed("PutItem", Some("snake_case")), "put_item");
    assert_eq!(renamed("PutItem", Some("SCREAMING_SNAKE_CASE")), "PUT_ITEM");
    assert_eq!(renamed("PutItem", Some("camelCase")), "putItem");
    assert_eq!(renamed("put_item", Some("PascalCase")), "PutItem");
    assert_eq!(renamed("PutItem", Some("lower")), "putitem");
    assert_eq!(renamed("PutItem", Some("verbatim")), "PutItem");
    assert_eq!(renamed("PutItem", None), "put-item");
    let arms = "impl Cmd {\n    fn run(&self) {\n        match self {\n            Self::ListAll => a(),\n            _ => {}\n        }\n        match o {\n            Some(cli::Cmd::Remove { x }) => b(x),\n            Ok(&Cmd::ListAll) => {}\n            Some(x) => c(x),\n            Option::None => d(),\n            None => e(),\n        }\n    }\n}\n";
    let mods = "#[cfg(test)]\nmod tests;\n#[cfg(test)]\n#[path = \"t/x.rs\"]\nmod x;\n#[cfg(not(test))]\nmod y;\nmod z { #[cfg(test)] mod w; }\n#[cfg(test)]\nmod inline {}\n";
    let m = parse(mods).expect("parse");
    assert_eq!(
        m.test_mods,
        [
            ("tests".to_string(), None),
            ("x".to_string(), Some("t/x.rs".to_string()))
        ]
    );
    let p = parse(arms).expect("parse");
    let paths: Vec<Vec<&str>> = p
        .arms
        .iter()
        .map(|a| {
            a.alts[0]
                .iter()
                .flat_map(|p| &p.segs)
                .map(String::as_str)
                .collect()
        })
        .collect();
    assert_eq!(
        paths,
        [
            vec!["Cmd", "ListAll"],
            vec![],
            vec!["cli", "Cmd", "Remove"],
            vec!["Cmd", "ListAll"],
            vec![],
            vec!["Option", "None"],
            vec![]
        ]
    );
    let opt_flags: Vec<(bool, bool)> = p.arms.iter().map(|a| (a.pat_none, a.pat_some)).collect();
    assert_eq!(
        opt_flags,
        [
            (false, false),
            (false, false),
            (false, true),
            (false, false),
            (false, true),
            (true, false),
            (true, false),
        ]
    );
    assert_eq!(p.arms[2].alts[0][0].at, Pos { line: 7, col: 27 });
    let e: Vec<(&str, &str)> = s
        .exports
        .iter()
        .map(|e| (e.label.as_str(), e.verb))
        .collect();
    assert_eq!(e, [("new S", "WASM"), ("S.reachAll", "WASM"), ("ffi", "C")]);
}

#[test]
fn select_macros_extract_calls_and_conditions() {
    let src = r#"async fn run() {
    let x = tokio::select! {
        biased;
        _ = physics_tick.tick(), if graph_animating => {
            app.dispatch(Action::Tick);
            true
        }
        () = cancelled(&mut cancel) => {}
        Some(ev) = events_rx.recv() => handle(ev),
        else => fallback(),
    };
    futures::select! {
        msg = rx.next() => on_msg(msg),
        complete => on_done(),
        default => on_idle(),
    }
    let _ = tx.send(CoreEvent::VaultIndexed { stats });
}
"#;
    let s = parse(src).expect("parse");
    let names: Vec<&str> = s.calls.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "tick",
            "dispatch",
            "cancelled",
            "recv",
            "handle",
            "fallback",
            "next",
            "on_msg",
            "on_done",
            "on_idle",
            "send",
        ]
    );
    let labels: Vec<&str> = s.conds.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "[select: physics_tick.tick() if graph_animating]",
            "[select: cancelled(&mut cancel)]",
            "[select: events_rx.recv()]",
            "[select: else]",
            "[select: rx.next()]",
            "[select: complete]",
            "[select: default]",
        ]
    );
    // CoreEvent::VaultIndexed { stats } names the enum `CoreEvent`, not the variant
    let send = s.calls.iter().find(|c| c.name == "send").expect("send");
    assert_eq!(send.arg_type.as_deref(), Some("CoreEvent"));
}
