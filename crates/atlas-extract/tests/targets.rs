//! A package whose binary calls its library's `main` (rust-analyzer gives both the same symbol)
//! and clap derive subcommands in another package, nested through a namespace struct, a
//! flattened enum and an or-pattern. The index is written here by hand.
use atlas_common::config::Config;
use atlas_extract::Input;
use atlas_extract::index::{Def, Document, Index, Info, Kind, Pos, Range, Ref};
use atlas_extract::workspace::{Package, Target, Workspace};
use atlas_model::schema::{BaseCommit, Repo};
use std::collections::HashMap;

const CLI: &str = r#"#[derive(Subcommand)]
pub enum Commands {
    /// Manage packages.
    Pkg(PkgNamespace),
    #[command(flatten)]
    Project(Box<ProjectCommand>),
}

#[derive(Args)]
pub struct PkgNamespace {
    #[command(subcommand)]
    pub command: PkgCommand,
}

#[derive(Subcommand)]
pub enum PkgCommand {
    /// Installs packages.
    Install(String),
    /// Lists packages.
    List,
    /// Runs a tool.
    Run(String),
    #[command(hide = true)]
    X(String),
}

#[derive(Subcommand)]
pub enum ProjectCommand {
    /// Syncs the project.
    Sync(String),
}
"#;

const LIB: &str = r#"use app_cli::{Commands, PkgCommand, PkgNamespace, ProjectCommand};

pub fn main(cli: Commands) -> Option<u8> {
    let quiet = match &cli {
        Commands::Pkg(PkgNamespace { command: PkgCommand::List }) => is_quiet(),
        _ => false,
    };
    match cli {
        Commands::Pkg(PkgNamespace { command: PkgCommand::Install(a) }) => {
            let s = settings(a);
            install(s, quiet)
        }
        Commands::Pkg(PkgNamespace { command: PkgCommand::List }) => {
            list()?;
            Some(0)
        }
        Commands::Pkg(PkgNamespace { command: v @ (PkgCommand::Run(_) | PkgCommand::X(_)) }) => {
            let a = match v {
                PkgCommand::Run(a) => a,
                PkgCommand::X(a) => a,
                _ => unreachable!(),
            };
            run_tool(a)
        }
        Commands::Project(p) => project(*p),
    }
}

fn project(p: ProjectCommand) -> Option<u8> {
    match p {
        ProjectCommand::Sync(a) => {
            let s = settings(a);
            sync(s)
        }
    }
}

fn is_quiet() -> bool {
    helper()
}

fn helper() -> bool {
    false
}

fn settings(a: String) -> String {
    a
}

fn install(s: String, q: bool) -> Option<u8> {
    Some(0)
}

fn list() -> Option<u8> {
    None
}

fn run_tool(a: String) -> Option<u8> {
    Some(0)
}

fn sync(s: String) -> Option<u8> {
    Some(0)
}
"#;

const BIN: &str = r#"use app::main as app_main;

fn main() {
    helper();
    app_main(parse());
}

fn helper() {
}

fn parse() -> app_cli::Commands {
    todo!()
}
"#;

/// Where the `n`th `needle` starts, plus `skip` columns.
fn at(src: &str, needle: &str, n: usize, skip: u32) -> Pos {
    let i = src.match_indices(needle).nth(n).expect(needle).0;
    let line = src[..i].matches('\n').count() as u32;
    let col = (i - src[..i].rfind('\n').map_or(0, |j| j + 1)) as u32 + skip;
    Pos { line, col }
}

fn sym(pkg: &str, desc: &str) -> String {
    format!("rust-analyzer cargo {pkg} 0.1.0 {desc}")
}

/// A top-level function: from its `fn` line to the next `}` at the start of a line.
fn def(src: &str, name: &str) -> Def {
    let start = at(src, &format!("fn {name}("), 0, 0);
    let from = src
        .match_indices(&format!("fn {name}("))
        .next()
        .expect(name)
        .0;
    let close = from + src[from..].find("\n}\n").expect("end") + 1;
    let end_line = src[..close].matches('\n').count() as u32;
    Def {
        symbol: sym("app", &format!("{name}().")).into(),
        at: Pos {
            line: start.line,
            col: start.col + 3,
        },
        range: Range {
            start: Pos {
                line: start.line,
                col: 0,
            },
            end: Pos {
                line: end_line,
                col: 1,
            },
        },
    }
}

fn call(src: &str, needle: &str, n: usize, name: &str) -> Ref {
    Ref {
        symbol: sym("app", &format!("{name}().")).into(),
        at: at(src, needle, n, 0),
    }
}

/// `Enum::Variant` written in `src` (the `n`th), as a reference to app-cli's variant.
fn variant(src: &str, e: &str, v: &str, n: usize) -> Ref {
    let path = format!("{e}::{v}");
    Ref {
        symbol: sym("app-cli", &format!("{e}#{v}.")).into(),
        at: at(src, &path, n, e.len() as u32 + 2),
    }
}

fn input() -> (Index, Workspace) {
    let lib_fns = [
        "main", "project", "is_quiet", "helper", "settings", "install", "list", "run_tool", "sync",
    ];
    let mut lib_refs = vec![
        call(LIB, "is_quiet()", 0, "is_quiet"),
        call(LIB, "settings(a)", 0, "settings"),
        call(LIB, "install(s", 0, "install"),
        call(LIB, "list()?", 0, "list"),
        call(LIB, "run_tool(a)", 0, "run_tool"),
        call(LIB, "project(*p)", 0, "project"),
        call(LIB, "settings(a)", 1, "settings"),
        call(LIB, "sync(s)", 0, "sync"),
        call(LIB, "helper()", 0, "helper"),
        variant(LIB, "Commands", "Pkg", 0),
        variant(LIB, "PkgCommand", "List", 0),
        variant(LIB, "Commands", "Pkg", 1),
        variant(LIB, "PkgCommand", "Install", 0),
        variant(LIB, "Commands", "Pkg", 2),
        variant(LIB, "PkgCommand", "List", 1),
        variant(LIB, "Commands", "Pkg", 3),
        variant(LIB, "PkgCommand", "Run", 0),
        variant(LIB, "PkgCommand", "X", 0),
        variant(LIB, "PkgCommand", "Run", 1),
        variant(LIB, "PkgCommand", "X", 1),
        variant(LIB, "Commands", "Project", 0),
        variant(LIB, "ProjectCommand", "Sync", 0),
    ];
    lib_refs.sort_by_key(|r| r.at);
    let mut bin_refs = vec![
        call(BIN, "main as", 0, "main"),
        call(BIN, "helper();", 0, "helper"),
        call(BIN, "app_main(parse", 0, "main"),
        call(BIN, "parse())", 0, "parse"),
    ];
    bin_refs.sort_by_key(|r| r.at);
    let defs = |src: &str, names: &[&str]| {
        let mut d: Vec<Def> = names.iter().map(|n| def(src, n)).collect();
        d.sort_by_key(|d| (d.range.start, d.at));
        d
    };
    let documents = vec![
        Document {
            path: "app-cli/src/lib.rs".into(),
            defs: Vec::new(),
            refs: Vec::new(),
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        },
        Document {
            path: "app/src/bin/app.rs".into(),
            defs: defs(BIN, &["main", "helper", "parse"]),
            refs: bin_refs,
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        },
        Document {
            path: "app/src/lib.rs".into(),
            defs: defs(LIB, &lib_fns),
            refs: lib_refs,
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        },
    ];
    let mut symbols = HashMap::new();
    for n in lib_fns.iter().chain(&["parse"]) {
        symbols.insert(
            sym("app", &format!("{n}().")).into(),
            Info {
                kind: Kind::Function,
                doc: None,
                sig: None,
            },
        );
    }
    let target = |name: &str, kind: &str, src: &str| Target {
        name: name.into(),
        kind: vec![kind.into()],
        src_path: src.into(),
        optional_feature: false,
        ..Default::default()
    };
    let ws = Workspace {
        packages: vec![
            Package {
                name: "app".into(),
                dir: "app".into(),
                description: None,
                targets: vec![
                    target("app", "lib", "app/src/lib.rs"),
                    target("app", "bin", "app/src/bin/app.rs"),
                ],
                deps: Some(vec!["app-cli".into()]),
                dev_deps: None,
                ..Default::default()
            },
            Package {
                name: "app-cli".into(),
                dir: "app-cli".into(),
                description: None,
                targets: vec![target("app_cli", "lib", "app-cli/src/lib.rs")],
                deps: Some(Vec::new()),
                dev_deps: None,
                ..Default::default()
            },
        ],
    };
    (Index { documents, symbols }, ws)
}

#[test]
fn library_main_and_nested_subcommands() {
    let (index, ws) = input();
    let read = |p: &str| {
        Some(
            match p {
                "app-cli/src/lib.rs" => CLI,
                "app/src/lib.rs" => LIB,
                "app/src/bin/app.rs" => BIN,
                _ => return None,
            }
            .to_string(),
        )
    };
    let (atlas, report) = atlas_extract::extract(&Input {
        index: &index,
        workspace: &ws,
        read: &read,
        repo: Repo {
            name: "app".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
            library: None,
        },
        commit: BaseCommit {
            sha: "0000000".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        config: &Config::default(),
    });
    let commands: Vec<(&str, &str)> = atlas
        .base
        .commands
        .iter()
        .map(|c| (c.id.as_str(), c.root.as_str()))
        .collect();
    assert_eq!(
        commands,
        [
            ("app pkg install", "app::install"),
            ("app pkg list", "app::list"),
            ("app pkg run", "app::run_tool"),
            ("app pkg x", "app::run_tool"),
            ("app sync", "app::sync"),
            ("bin:app", "app::main@app/src/bin/app.rs"),
        ]
    );
    let desc = |id: &str| {
        atlas
            .base
            .commands
            .iter()
            .find(|c| c.id == id)
            .and_then(|c| c.desc.clone())
    };
    assert_eq!(
        desc("app pkg install").as_deref(),
        Some("Installs packages.")
    );
    assert_eq!(desc("app sync").as_deref(), Some("Syncs the project."));
    assert!(
        report.adapters.inline_handlers.is_empty(),
        "{:?}",
        report.adapters.inline_handlers
    );
    let edges: Vec<(&str, &str)> = atlas
        .base
        .edges
        .iter()
        .filter(|e| e.from.starts_with("app::main@app/src/bin/") || e.from == "app::is_quiet")
        .map(|e| (e.from.as_str(), e.to.as_str()))
        .collect();
    assert_eq!(
        edges,
        [
            (
                "app::main@app/src/bin/app.rs",
                "app::helper@app/src/bin/app.rs"
            ),
            ("app::main@app/src/bin/app.rs", "app::main@app/src/lib.rs"),
            ("app::main@app/src/bin/app.rs", "app::parse"),
            ("app::is_quiet", "app::helper@app/src/lib.rs"),
        ]
    );
}

#[test]
fn nested_cfg_regression_scip_resolves_the_innermost_visible_item() {
    let src = r#"
fn helper() {
}
fn first() {
    fn helper() { helper(); }
    helper();
}
fn second() {
    fn helper() {}
    fn deeper() {
        helper();
        fn helper() { deeper(); }
    }
    deeper();
    helper();
}
fn outside() {
    helper();
}
"#;
    let (_, workspace) = input();
    let mut defs: Vec<_> = ["helper", "first", "second", "outside"]
        .into_iter()
        .map(|name| def(src, name))
        .collect();
    for (name, item) in [
        ("helper", "fn helper() { helper(); }"),
        ("helper", "fn helper() {}"),
        (
            "deeper",
            "fn deeper() {\n        helper();\n        fn helper() { deeper(); }\n    }",
        ),
        ("helper", "fn helper() { deeper(); }"),
    ] {
        defs.push(Def {
            symbol: sym("app", &format!("{name}().")).into(),
            at: at(src, item, 0, 3),
            range: Range {
                start: at(src, item, 0, 0),
                end: Pos {
                    line: at(src, item, 0, 0).line + item.matches('\n').count() as u32,
                    col: if let Some((_, last)) = item.rsplit_once('\n') {
                        last.len() as u32
                    } else {
                        at(src, item, 0, item.len() as u32).col
                    },
                },
            },
        });
    }
    defs.sort_by_key(|d| d.at);
    let index = Index {
        symbols: defs
            .iter()
            .map(|d| {
                (
                    d.symbol.clone(),
                    Info {
                        kind: Kind::Function,
                        doc: None,
                        sig: None,
                    },
                )
            })
            .collect(),
        documents: vec![Document {
            path: "app/src/lib.rs".into(),
            defs,
            refs: (0..5)
                .map(|i| call(src, "helper();", i, "helper"))
                .collect(),
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        }],
    };
    let (atlas, _) = atlas_extract::extract(&Input {
        index: &index,
        workspace: &workspace,
        read: &|p| (p == "app/src/lib.rs").then(|| src.to_string()),
        repo: Repo {
            name: "app".into(),
            badge: None,
            example: None,
            version: None,
            lang: None,
            library: None,
        },
        commit: BaseCommit {
            sha: "0000000".into(),
            title: None,
            pr: None,
            merged_at: None,
        },
        config: &Config::default(),
    });
    let edges: Vec<_> = atlas
        .base
        .edges
        .iter()
        .map(|e| (e.from.as_str(), e.to.as_str()))
        .collect();
    assert_eq!(
        edges,
        [
            ("app::first", "app::helper@app/src/lib.rs#2"),
            (
                "app::helper@app/src/lib.rs#2",
                "app::helper@app/src/lib.rs#2"
            ),
            ("app::second", "app::helper@app/src/lib.rs#3"),
            ("app::deeper", "app::helper@app/src/lib.rs#4"),
            ("app::outside", "app::helper@app/src/lib.rs"),
        ]
    );
}
