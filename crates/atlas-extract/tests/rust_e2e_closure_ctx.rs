use atlas_engine::Graph;
use atlas_extract::{
    Input,
    config::Config,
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
