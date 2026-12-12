use atlas_common::config::Config;
use atlas_engine::Graph;
use atlas_extract::{
    Input,
    index::{Def, Document, Index, Info, Kind, Pos, Range, Ref, Sym},
    workspace::{Package, Target, Workspace},
};
use atlas_model::{
    History,
    schema::{Atlas, EdgeKind},
};
use std::collections::HashMap;

const SHARED: &str = "\
pub trait Plane: Sync { fn run(&self); }
pub static PLANE: std::sync::OnceLock<&'static dyn Plane> = std::sync::OnceLock::new();
pub fn dispatch(p: &dyn Plane) { p.run(); }
pub fn enter<T>() { if let Some(p) = PLANE.get() { dispatch(*p); } }
pub struct Local;
impl Plane for Local {
    fn run(&self) {}
}
";
const APP_A: &str = "\
pub struct PlaneA;
impl shared::Plane for PlaneA {
    fn run(&self) {}
}
";
const IMPL: &str = "app_a::<PlaneA as Plane>::run";

fn package(name: &str, kind: &str, deps: &[&str]) -> Package {
    let file = if kind == "bin" { "main.rs" } else { "lib.rs" };
    Package {
        name: name.into(),
        dir: name.into(),
        targets: vec![Target {
            name: name.into(),
            kind: vec![kind.into()],
            src_path: format!("{name}/src/{file}"),
            ..Default::default()
        }],
        deps: Some(deps.iter().map(|s| s.to_string()).collect()),
        ..Default::default()
    }
}

fn workspace() -> Workspace {
    let mut app_b = package("app_b", "bin", &["shared"]);
    app_b.dev_deps = Some(vec!["app_a".into()]);
    Workspace {
        packages: vec![
            package("app_a", "lib", &["shared"]),
            app_b,
            package("shared", "lib", &[]),
            package("umbrella", "bin", &["app_a", "shared"]),
        ],
    }
}

fn extract(ws: &Workspace, types: &[&str]) -> Atlas {
    let calls: Vec<_> = types.iter().map(|ty| format!("enter::<{ty}>")).collect();
    let body: String = calls
        .iter()
        .map(|call| format!("shared::{call}(); "))
        .collect();
    let local_main = format!("fn main() {{ let _ = shared::PLANE.set(&shared::Local); {body} }}");
    let umbrella_main =
        format!("fn main() {{ let _ = shared::PLANE.set(&app_a::PlaneA); {body} }}");
    let mut index = Index::default();
    let mut sources = HashMap::new();
    let symbol =
        |pkg: &str, desc: &str| Sym::from(format!("rust-analyzer cargo {pkg} 0.1.0 {desc}"));
    for pkg in &ws.packages {
        let name = pkg.name.as_str();
        let src = match name {
            "shared" => SHARED,
            "app_a" => APP_A,
            "umbrella" => &umbrella_main,
            _ => &local_main,
        };
        let path = pkg.targets[0].src_path.clone();
        sources.insert(path.clone(), src);
        let lines: Vec<_> = src.lines().collect();
        let pos = |line: usize, word: &str| Pos {
            line: line as u32,
            col: lines[line].find(word).unwrap() as u32,
        };
        let mut doc = Document {
            path,
            defs: vec![],
            refs: vec![],
            locals: vec![],
            local_occ: vec![],
            local_info: Default::default(),
        };
        let mut define = |line: usize, word, desc, kind| {
            let sym = symbol(name, desc);
            index.symbols.insert(
                sym.clone(),
                Info {
                    kind,
                    doc: None,
                    sig: None,
                },
            );
            doc.defs.push(Def {
                at: pos(line, word),
                symbol: sym,
                range: Range {
                    start: pos(line, ""),
                    end: Pos {
                        line: line as u32,
                        col: lines[line].len() as u32,
                    },
                },
            });
        };
        let mut refer = |line, word, desc| {
            doc.refs.push(Ref {
                at: pos(line, word),
                symbol: symbol("shared", desc),
            })
        };
        match name {
            "shared" => {
                define(0, "Plane", "Plane#", Kind::Trait);
                define(0, "run", "Plane#run().", Kind::TraitMethod);
                define(2, "dispatch", "dispatch().", Kind::Function);
                define(3, "enter", "enter().", Kind::Function);
                define(4, "Local", "Local#", Kind::Type);
                define(6, "run", "impl#[Local][Plane]run().", Kind::Method);
                refer(2, "run", "Plane#run().");
                refer(3, "dispatch", "dispatch().");
                refer(5, "Plane", "Plane#");
            }
            "app_a" => {
                define(0, "PlaneA", "PlaneA#", Kind::Type);
                define(2, "run", "impl#[PlaneA][Plane]run().", Kind::Method);
                refer(1, "Plane", "Plane#");
            }
            _ => {
                define(0, "main", "main().", Kind::Function);
                for call in &calls {
                    refer(0, call, "enter().");
                }
            }
        }
        index.documents.push(doc);
    }
    atlas_extract::extract(&Input {
        index: &index,
        workspace: ws,
        config: &Config::default(),
        read: &|p| sources.get(p).map(|s| s.to_string()),
        repo: serde_json::from_str(r#"{"name":"closures"}"#).unwrap(),
        commit: serde_json::from_str(r#"{"sha":"0000001"}"#).unwrap(),
    })
    .0
}

#[test]
fn binary_closure_guards_shared_dispatch_across_calls() {
    let atlas = extract(&workspace(), &["u8"]);
    let history = History::new(&atlas);
    let snap = history.snapshot(0);
    let graph = Graph::new(&snap);
    let node = |id| graph.node(id).unwrap();
    let small = graph.bfs(node("app_b::main"));
    assert!(small.has(node("shared::dispatch")));
    assert!(small.has(node("shared::<Local as Plane>::run")));
    assert!(!small.has(node(IMPL)));
    assert!(graph.bfs(node("umbrella::main")).has(node(IMPL)));
    assert!(graph.bfs(node("shared::dispatch")).has(node(IMPL)));
}

#[test]
fn common_dyn_target_or_unknown_dependencies_keep_edges_context_free() {
    let mut ws = workspace();
    ws.packages[1].deps = Some(vec!["app_a".into()]); // shared is now transitive
    let common = extract(&ws, &["u8"]);
    ws.packages[1].deps = None; // old workspace metadata
    let unknown = extract(&ws, &["u8"]);
    for atlas in [common, unknown] {
        assert!(
            atlas
                .base
                .edges
                .iter()
                .any(|e| e.kind == EdgeKind::Dyn && e.to == IMPL)
        );
        assert!(atlas.base.edges.iter().all(|e| e.ctx.is_none()));
    }
}

#[test]
fn more_than_sixteen_binaries_keep_their_link_sets() {
    let mut ws = workspace();
    for i in 0..17 {
        ws.packages
            .push(package(&format!("extra_{i}"), "bin", &["shared"]));
    }
    let atlas = extract(&ws, &["u8"]);
    let history = History::new(&atlas);
    let snap = history.snapshot(0);
    let graph = Graph::new(&snap);
    let target = graph.node(IMPL).unwrap();
    for pkg in ws.packages.iter().filter(|p| p.targets[0].kind == ["bin"]) {
        let main = graph.node(&format!("{}::main", pkg.name)).unwrap();
        assert_eq!(
            graph.bfs(main).has(target),
            pkg.name == "umbrella",
            "{}",
            pkg.name
        );
    }
}

#[test]
fn widening_type_bindings_preserves_the_binary_closure() {
    let types = [
        "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize",
        "f32", "f64", "char", "bool", "String",
    ];
    for (calls, expected_contexts) in [(16, 16), (17, 1)] {
        let atlas = extract(&workspace(), &types[..calls]);
        let edge = atlas
            .base
            .edges
            .iter()
            .find(|e| e.from == "app_b::main" && e.to == "shared::enter")
            .unwrap();
        assert_eq!(edge.step_ctx(None).len(), expected_contexts);
        let history = History::new(&atlas);
        let snap = history.snapshot(0);
        let graph = Graph::new(&snap);
        let small = graph.bfs(graph.node("app_b::main").unwrap());
        assert!(small.has(graph.node("shared::dispatch").unwrap()));
        assert!(!small.has(graph.node(IMPL).unwrap()));
    }
}

fn fixture_doc(
    index: &mut Index,
    pkg: &Package,
    src: &str,
    methods: &[(&str, &str)],
    refs: &[(&str, &str, &str)],
) {
    let symbol =
        |pkg: &str, desc: &str| Sym::from(format!("rust-analyzer cargo {pkg} 0.1.0 {desc}"));
    let syntax = atlas_extract::syntax::parse(src).unwrap();
    let lines: Vec<_> = src.lines().collect();
    let mut doc = Document {
        path: pkg.targets[0].src_path.clone(),
        defs: vec![],
        refs: vec![],
        locals: vec![],
        local_occ: vec![],
        local_info: Default::default(),
    };
    let mut define = |at, range, desc: &str, kind| {
        let symbol = symbol(&pkg.name, desc);
        index.symbols.insert(
            symbol.clone(),
            Info {
                kind,
                doc: None,
                sig: None,
            },
        );
        doc.defs.push(Def { at, range, symbol });
    };
    for (at, range) in syntax.fn_items {
        let name = lines[at.line as usize][at.col as usize..]
            .split(['<', '('])
            .next()
            .unwrap();
        if let Some((_, desc)) = methods.iter().find(|(n, _)| *n == name) {
            define(at, range, desc, Kind::Method);
        } else {
            define(at, range, &format!("{name}()."), Kind::Function);
        }
    }
    for (line, text) in lines.iter().enumerate() {
        if let Some(tail) = text
            .strip_prefix("pub enum ")
            .or_else(|| text.strip_prefix("pub struct "))
        {
            let name = tail
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .next()
                .unwrap();
            let at = Pos {
                line: line as u32,
                col: (text.len() - tail.len()) as u32,
            };
            define(
                at,
                Range { start: at, end: at },
                &format!("{name}#"),
                Kind::Type,
            );
        }
    }
    for &(needle, word, desc) in refs {
        let (pkg, desc) = desc.split_once(' ').unwrap();
        let offset = needle.rfind(word).unwrap();
        for (line, text) in lines.iter().enumerate() {
            for (col, _) in text.match_indices(needle) {
                doc.refs.push(Ref {
                    at: Pos {
                        line: line as u32,
                        col: (col + offset) as u32,
                    },
                    symbol: symbol(pkg, desc),
                });
            }
        }
    }
    doc.defs.sort_by_key(|d| d.at);
    doc.refs.sort_by_key(|r| r.at);
    index.documents.push(doc);
}

fn mono_fixture(types: &[&str], known_deps: bool) -> Atlas {
    let mut ws = Workspace {
        packages: vec![
            package("small", "bin", &["shared"]),
            package("full", "bin", &["shared", "lock"]),
            package("shared", "lib", &[]),
            package("lock", "lib", &[]),
        ],
    };
    if !known_deps {
        ws.packages[0].deps = None;
    }
    let calls = types
        .iter()
        .map(|t| format!("shared::deserialize::<{t}>(); "))
        .collect::<String>();
    let main = format!("fn main() {{ {calls} }}");
    let shared = r#"pub fn deserialize<T>() { visit(); std::thread::spawn(|| dispatch()); }
pub fn visit() {}
pub fn dispatch() { let (tx, _) = std::sync::mpsc::channel(); tx.send(Message).unwrap(); }
pub fn receive(rx: std::sync::mpsc::Receiver<Message>) { rx.recv().unwrap(); visit(); }
pub struct Message;
pub fn main() {}
"#;
    let lock = "pub fn custom() { fmt(); }\npub fn fmt() {}";
    let docs = [&main, &main, shared, lock];
    let refs = [
        (
            "shared::deserialize",
            "deserialize",
            "shared deserialize().",
        ),
        (" visit();", "visit", "shared visit()."),
        ("|| dispatch()", "dispatch", "shared dispatch()."),
        ("thread::spawn", "spawn", "std thread/spawn()."),
        ("tx.send", "send", "std sync/mpsc/impl#[`Sender<T>`]send()."),
        (
            "rx.recv",
            "recv",
            "std sync/mpsc/impl#[`Receiver<T>`]recv().",
        ),
        ("send(Message)", "Message", "shared Message#"),
        (" fmt();", "fmt", "lock fmt()."),
    ];
    let mut index = Index::default();
    let mut sources = HashMap::new();
    for (pkg, src) in ws.packages.iter().zip(docs) {
        fixture_doc(&mut index, pkg, src, &[], &refs);
        sources.insert(pkg.targets[0].src_path.as_str(), src);
    }
    // Each mapped caller reaches custom through the same external instantiation.
    let ir = r#"
define void @visitor() !dbg !1 {
  call void @adapter()
}
define void @small() !dbg !2 {
  call void @adapter()
}
define void @library_main() !dbg !3 {
  call void @adapter()
}
define internal void @adapter() {
  call void @custom()
}
define void @custom() !dbg !4 {
}
!1 = !DISubprogram(name: "visit", file: !5, line: 2)
!2 = !DISubprogram(name: "main", file: !6, line: 1)
!3 = !DISubprogram(name: "main", file: !5, line: 6)
!4 = !DISubprogram(name: "custom", file: !7, line: 1)
!5 = !DIFile(filename: "shared/src/lib.rs", directory: "")
!6 = !DIFile(filename: "small/src/main.rs", directory: "")
!7 = !DIFile(filename: "lock/src/lib.rs", directory: "")
"#;
    let file = std::env::temp_dir().join(format!(
        "atlas-closure-{}-{}.ll",
        std::process::id(),
        types.len()
    ));
    std::fs::write(&file, ir).unwrap();
    let input = Input {
        index: &index,
        workspace: &ws,
        config: &Config::default(),
        read: &|p| sources.get(p).map(|s| s.to_string()),
        repo: serde_json::from_str(r#"{"name":"closures"}"#).unwrap(),
        commit: serde_json::from_str(r#"{"sha":"0000001"}"#).unwrap(),
    };
    let ir = atlas_common::mono_ir::Input {
        workspace: std::env::current_dir().unwrap(),
        files: vec![file.clone()],
        complete: false,
        expected_targets: ws.packages.len(),
    };
    let atlas =
        atlas_extract::try_extract_with_compiler(&input, &Default::default(), &[], Some(&ir))
            .unwrap()
            .0;
    std::fs::remove_file(file).unwrap();
    atlas
}

#[test]
fn mono_visitors_keep_binary_provenance_without_dynamic_edges() {
    let types = [
        "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize",
        "f32", "f64", "char", "bool", "String",
    ];
    let unknown = mono_fixture(&types[..1], false);
    assert!(unknown.base.edges.iter().any(|e| e.from == "small::main"
        && e.to == "lock::custom"
        && e.via.as_deref() == Some("mono")));
    for (count, contexts) in [(1, 1), (16, 16), (17, 1)] {
        let atlas = mono_fixture(&types[..count], true);
        let edges = &atlas.base.edges;
        let edge = |from, to| {
            edges
                .iter()
                .find(|e| e.from == from && e.to == to)
                .unwrap_or_else(|| panic!("{from} -> {to}: {edges:?}"))
        };
        assert!(edges.iter().all(|e| e.kind != EdgeKind::Dyn));
        assert!(
            edges
                .iter()
                .all(|e| e.from != "small::main" || e.to != "lock::custom")
        );
        assert_eq!(
            edge("shared::visit", "lock::custom").via.as_deref(),
            Some("mono")
        );
        assert_eq!(
            edge("shared::main", "lock::custom").via.as_deref(),
            Some("mono")
        );
        assert_eq!(
            edge("small::main", "shared::deserialize")
                .step_ctx(None)
                .len(),
            contexts
        );
        assert_eq!(
            edge("shared::deserialize", "shared::dispatch").kind,
            EdgeKind::Spawn
        );
        assert_eq!(
            edge("shared::dispatch", "shared::receive").kind,
            EdgeKind::Chan
        );

        let history = History::new(&atlas);
        let snap = history.snapshot(0);
        let graph = Graph::new(&snap);
        let node = |id| graph.node(id).unwrap();
        let small = graph.bfs(node("small::main"));
        for id in ["shared::visit", "shared::dispatch", "shared::receive"] {
            assert!(small.has(node(id)), "{id}");
        }
        for id in ["lock::custom", "lock::fmt"] {
            assert!(!small.has(node(id)), "{id}");
            assert!(graph.bfs(node("full::main")).has(node(id)));
            assert!(graph.bfs(node("shared::visit")).has(node(id)));
        }
    }
}

#[test]
fn mir_from_checks_the_source_type_even_for_one_visible_impl() {
    let ws = Workspace {
        packages: vec![package("support", "lib", &[])],
    };
    let pkg = &ws.packages[0];
    let src = r#"use std::process::ExitCode;
pub enum ExitStatus { Error }
impl From<ExitStatus> for ExitCode {
    fn from(_: ExitStatus) -> Self { Self::from(2) }
}
pub fn main() -> ExitCode { ExitCode::from(2) }
pub fn local(s: ExitStatus) -> ExitCode { ExitCode::from(s) }
pub fn foreign(s: std::process::ExitStatus) { let _ = s; }
"#;
    let mut ix = Index::default();
    fixture_doc(
        &mut ix,
        pkg,
        src,
        &[("from", "impl#[ExitCode][`From<ExitStatus>`]from().")],
        &[
            ("From<ExitStatus>", "From", "core convert/From#"),
            ("From<ExitStatus>", "ExitStatus", "support ExitStatus#"),
            ("for ExitCode", "ExitCode", "std process/ExitCode#"),
        ],
    );
    let mut mir = String::new();
    for (head, arg, operand) in [
        ("main()", "u8", "const 2_u8"),
        (
            "<impl at support/src/lib.rs:3:1: 3:35>::from(_1: ExitStatus)",
            "u8",
            "const 2_u8",
        ),
        ("local(_1: ExitStatus)", "ExitStatus", "move _1"),
        (
            "foreign(_1: std::process::ExitStatus)",
            "std::process::ExitStatus",
            "move _1",
        ),
    ] {
        use std::fmt::Write;
        writeln!(mir, "fn {head} -> ExitCode {{\n    bb0: {{\n        _0 = <ExitCode as From<{arg}>>::from({operand}) -> [return: bb1, unwind continue];\n    }}\n    bb1: {{\n        return;\n    }}\n}}").unwrap();
    }
    let input = Input {
        index: &ix,
        workspace: &ws,
        config: &Config::default(),
        read: &|_| Some(src.to_owned()),
        repo: serde_json::from_str(r#"{"name":"conversions"}"#).unwrap(),
        commit: serde_json::from_str(r#"{"sha":"0000001"}"#).unwrap(),
    };
    let unit = atlas_extract::implicit_drop::MirUnit {
        package: pkg.name.clone(),
        target_name: pkg.name.clone(),
        root_file: pkg.targets[0].src_path.clone(),
        text: mir,
    };
    let (atlas, _) =
        atlas_extract::try_extract_with_mir(&input, &Default::default(), &[unit]).unwrap();
    let calls: Vec<_> = atlas
        .base
        .edges
        .iter()
        .filter(|e| e.via.as_deref() == Some("MIR call"))
        .map(|e| (e.from.as_str(), e.to.as_str()))
        .collect();
    assert_eq!(
        calls,
        [(
            "support::local",
            "support::<ExitCode as From<ExitStatus>>::from"
        )]
    );
}
