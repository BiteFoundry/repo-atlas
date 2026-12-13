//! A tonic service with two impls of its server trait (the real one and a telemetry wrapper the
//! server is built over), and two spawned loops that sleep: one runs every period, the other
//! backs off while it waits for a condition. The index is written here by hand.
use atlas_common::config::Config;
use atlas_extract::Input;
use atlas_extract::index::{Def, Document, Index, Info, Kind, Pos, Range, Ref};
use atlas_extract::workspace::{Package, Target, Workspace};
use atlas_model::schema::{BaseCommit, Repo};
use std::collections::HashMap;

const SRC: &str = r#"use svc_proto::inventory_server::{Inventory, InventoryServer};
use tonic::Request;

pub struct Service;

pub struct Telemetry<T> {
    inner: T,
}

impl Inventory for Service {
    async fn get_stock(&self, r: Request<u32>) -> u32 {
        count(r)
    }
}

impl<T: Inventory> Inventory for Telemetry<T> {
    async fn get_stock(&self, r: Request<u32>) -> u32 {
        self.inner.get_stock(r).await
    }
}

pub fn serve() {
    let _ = InventoryServer::new(Telemetry::new(Service));
    tokio::spawn(report());
    tokio::spawn(wait_ready());
}

fn count(r: Request<u32>) -> u32 {
    todo!()
}

async fn report() {
    loop {
        count_all();
        tokio::time::sleep(PERIOD).await;
    }
}

async fn wait_ready() {
    let mut delay = START;
    while !ready() {
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(MAX);
    }
}

fn ready() -> bool {
    todo!()
}

fn count_all() {
    todo!()
}
"#;

/// Where the `n`th `needle` starts, plus `skip` columns.
fn at(needle: &str, n: usize, skip: u32) -> Pos {
    let i = SRC.match_indices(needle).nth(n).expect(needle).0;
    let line = SRC[..i].matches('\n').count() as u32;
    let col = (i - SRC[..i].rfind('\n').map_or(0, |j| j + 1)) as u32 + skip;
    Pos { line, col }
}

fn sym(pkg: &str, desc: &str) -> String {
    format!("rust-analyzer cargo {pkg} 0.1.0 {desc}")
}

/// A function from the line of its `n`th `fn name(` to the next line that is `indent` and `}`.
fn def(name: &str, n: usize, indent: &str, symbol: &str) -> Def {
    let needle = format!("fn {name}(");
    let name_at = at(&needle, n, 3);
    let from = SRC.match_indices(&needle).nth(n).expect(name).0;
    let close = format!("\n{indent}}}\n");
    let end = from + SRC[from..].find(&close).expect("end") + close.len() - 1;
    let end_line = SRC[..end].matches('\n').count() as u32;
    Def {
        symbol: sym("svc", symbol).into(),
        at: name_at,
        range: Range {
            start: Pos {
                line: name_at.line,
                col: 0,
            },
            end: Pos {
                line: end_line,
                col: indent.len() as u32 + 1,
            },
        },
    }
}

fn reference(symbol: String, needle: &str, n: usize, skip: u32) -> Ref {
    Ref {
        symbol: symbol.into(),
        at: at(needle, n, skip),
    }
}

fn input() -> (Index, Workspace) {
    let mut defs = vec![
        def(
            "get_stock",
            0,
            "    ",
            "impl#[Service][Inventory]get_stock().",
        ),
        def(
            "get_stock",
            1,
            "    ",
            "impl#[`Telemetry<T>`][Inventory]get_stock().",
        ),
        def("serve", 0, "", "serve()."),
        def("count", 0, "", "count()."),
        def("report", 0, "", "report()."),
        def("wait_ready", 0, "", "wait_ready()."),
        def("ready", 0, "", "ready()."),
        def("count_all", 0, "", "count_all()."),
    ];
    defs.sort_by_key(|d| (d.range.start, d.at));
    let request = sym("tonic", "request/Request#");
    let trait_ = sym("svc-proto", "inventory_server/Inventory#");
    let tokio = |d: &str| format!("rust-analyzer cargo tokio 1.0.0 {d}");
    let mut refs = vec![
        reference(trait_.clone(), "Inventory for Service", 0, 0),
        reference(request.clone(), "Request<u32>", 0, 0),
        reference(sym("svc", "count()."), "count(r)", 0, 0),
        reference(trait_.clone(), "Inventory for Telemetry", 0, 0),
        reference(request.clone(), "Request<u32>", 1, 0),
        reference(
            sym("svc-proto", "inventory_server/Inventory#get_stock()."),
            "get_stock(r)",
            0,
            0,
        ),
        reference(
            sym(
                "svc-proto",
                "inventory_server/impl#[`InventoryServer<T>`]new().",
            ),
            "InventoryServer::new",
            0,
            17,
        ),
        reference(tokio("task/spawn/spawn()."), "spawn(report", 0, 0),
        reference(sym("svc", "report()."), "report())", 0, 0),
        reference(tokio("task/spawn/spawn()."), "spawn(wait_ready", 0, 0),
        reference(sym("svc", "wait_ready()."), "wait_ready())", 0, 0),
        reference(request, "Request<u32>", 2, 0),
        reference(sym("svc", "count_all()."), "count_all();", 0, 0),
        reference(tokio("time/sleep/sleep()."), "sleep(PERIOD", 0, 0),
        reference(sym("svc", "ready()."), "ready() {", 0, 0),
        reference(tokio("time/sleep/sleep()."), "sleep(delay", 0, 0),
    ];
    refs.sort_by_key(|r| r.at);
    let mut symbols = HashMap::new();
    for d in &defs {
        symbols.insert(
            d.symbol.clone(),
            Info {
                kind: if d.symbol.contains("impl#") {
                    Kind::Method
                } else {
                    Kind::Function
                },
                doc: None,
                sig: None,
            },
        );
    }
    let documents = vec![
        Document {
            path: "svc-proto/src/lib.rs".into(),
            defs: Vec::new(),
            refs: Vec::new(),
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        },
        Document {
            path: "svc/src/lib.rs".into(),
            defs,
            refs,
            locals: Vec::new(),
            local_occ: Vec::new(),
            local_info: HashMap::new(),
        },
    ];
    let package = |name: &str| Package {
        name: name.into(),
        dir: name.into(),
        description: None,
        targets: vec![Target {
            name: name.replace('-', "_"),
            kind: vec!["lib".into()],
            src_path: format!("{name}/src/lib.rs"),
            optional_feature: false,
            ..Default::default()
        }],
        deps: Some(Vec::new()),
        dev_deps: None,
        ..Default::default()
    };
    let ws = Workspace {
        packages: vec![package("svc"), package("svc-proto")],
    };
    (Index { documents, symbols }, ws)
}

#[test]
fn server_wrapper_and_backoff_loop() {
    let (index, ws) = input();
    let read = |p: &str| (p == "svc/src/lib.rs").then(|| SRC.to_string());
    let (atlas, report) = atlas_extract::extract(&Input {
        index: &index,
        workspace: &ws,
        read: &read,
        repo: Repo {
            name: "svc".into(),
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
    // the server is built over the wrapper: tonic calls its method, which calls the real one
    assert_eq!(
        commands,
        [
            (
                "gRPC Inventory.GetStock",
                "svc::<Telemetry<T> as Inventory>::get_stock"
            ),
            ("TIMER svc::report", "svc::report"),
        ]
    );
    assert_eq!(report.adapters.rpcs, 1);
    assert_eq!(report.adapters.timers, 1);
    assert!(
        report.adapters.inline_handlers.is_empty(),
        "{:?}",
        report.adapters.inline_handlers
    );
}
