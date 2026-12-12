use atlas_common::config::Config;
use atlas_extract::{
    Input,
    index::{Def, Document, Index, Info, Kind, Pos, Range, Ref, Sym},
};
use atlas_model::schema::EdgeKind;

#[test]
fn open_dispatch_needs_an_active_inheritor_but_explicit_trait_calls_keep_the_body() {
    let template = r#"trait Run {
    fn run(&self) {}
}
struct A;
impl Run for A {
    fn run(&self) {}
}
struct B;
#[cfg(any())]
impl Run for B {}
fn open(r: &dyn Run) { r.run() }
fn explicit(r: &dyn Run) { Run::run(r) }"#;
    // Switching any() to all() preserves every SCIP position.
    let lines: Vec<_> = template.lines().collect();
    let pos = |line: usize, col: usize| Pos {
        line: line as u32,
        col: col as u32,
    };
    let at = |line: usize, name: &str| pos(line, lines[line].find(name).unwrap());
    let sym = |name| Sym::from(format!("rust-analyzer cargo demo 0.1.0 {name}"));
    let mut ix = Index::default();
    let mut defs = Vec::new();
    for (line, end, name, raw, kind) in [
        (0, 2, "Run", "Run#", Kind::Trait),
        (1, 1, "run", "Run#run().", Kind::TraitMethod),
        (3, 3, "A", "A#", Kind::Type),
        (5, 5, "run", "impl#[A][Run]run().", Kind::Method),
        (7, 7, "B", "B#", Kind::Type),
        (10, 10, "open", "open().", Kind::Function),
        (11, 11, "explicit", "explicit().", Kind::Function),
    ] {
        ix.symbols.insert(
            sym(raw),
            Info {
                kind,
                doc: None,
                sig: None,
            },
        );
        defs.push(Def {
            symbol: sym(raw),
            at: at(line, name),
            range: Range {
                start: pos(line, 0),
                end: pos(end, lines[end].len()),
            },
        });
    }
    let refs = [
        (4, "Run", "Run#"),
        (4, "A", "A#"),
        (9, "Run", "Run#"),
        (9, "B", "B#"),
        (10, "run()", "Run#run()."),
        (11, "Run::", "Run#"),
        (11, "run(r)", "Run#run()."),
    ]
    .into_iter()
    .map(|(line, name, raw)| Ref {
        symbol: sym(raw),
        at: at(line, name),
    })
    .collect();
    ix.documents.push(Document {
        path: "src/lib.rs".into(),
        defs,
        refs,
        locals: vec![],
        local_occ: vec![],
        local_info: Default::default(),
    });
    let workspace = serde_json::from_str(r#"{"packages":[{"name":"demo","dir":"","targets":[{"name":"demo","kind":["lib"],"src_path":"src/lib.rs"}],"deps":[]}]}"#).unwrap();
    for (cfg, inherited) in [("any()", false), ("all()", true)] {
        let (atlas, _) = atlas_extract::extract(&Input {
            index: &ix,
            workspace: &workspace,
            config: &Config::default(),
            read: &|_| Some(template.replace("any()", cfg)),
            repo: serde_json::from_str(r#"{"name":"demo"}"#).unwrap(),
            commit: serde_json::from_str(r#"{"sha":"0000000"}"#).unwrap(),
        });
        for (from, keep_default) in [("demo::open", inherited), ("demo::explicit", true)] {
            let has = |to, kind| {
                atlas
                    .base
                    .edges
                    .iter()
                    .any(|e| e.from == from && e.to == to && e.kind == kind)
            };
            assert!(has("demo::<A as Run>::run", EdgeKind::Dyn), "{cfg} {from}");
            assert_eq!(
                has("demo::Run::run", EdgeKind::Call),
                keep_default,
                "{cfg} {from}"
            );
        }
    }
}
